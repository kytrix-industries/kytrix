use std::{rc::Rc, sync::Arc};

use accesskit::{Action, ActionData, ActionRequest, Role, Toggled, TreeUpdate};
use ahash::{AHashMap, AHashSet};
use smol_str::SmolStr;
use taffy::{AvailableSpace, style::Display};

use crate::{
    a11y::{A11yProjector, from_a11y_id},
    animation::{
        AnimationHandle, AnimationTimeline, AnimationValue, Easing, GpuMotionSlot, MotionRefresh,
        MotionTable, NodeMotionSnapshot, PropertyKind, RepeatMode, TransitionCurve,
        union_phys_rect,
    },
    chart::{ChartContent, ChartStore},
    color::Color,
    error::{NodeError, RenderError},
    event::{EditorImeSnapshot, InputKind, KeyState, Modifiers, PointerButton},
    headless::RenderStats,
    interaction::{
        DispatchOutcome, DispatchedEvent, EventPhase, InteractionEngine, OverlayLayer,
        PopupDismissHandler, PopupId, PopupKind, PopupPlacement, Propagation, RoutedEvent,
        dispatch_path, dispatch_window_input, emit_focus_diff, reveal_node, route_scroll,
        sync_hover_from_hitboxes,
    },
    layout::LayoutStore,
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::types::Clipboard,
    reactive::{GenSlab, ReactiveRuntime, ScopeId},
    render::types::{RenderDamage, RendererBackend},
    resources::{ImageContent, ResourceManager},
    scene::{DisplayList, ambient_backdrop_from_style, paint_scene},
    style::{
        CanvasBackdrop, Cursor, InheritedPatch, LayoutStyle, NodeStateStyle, ShadowStyle,
        StateStyleTarget, VisualStyle, resolve_dirty_subtrees,
    },
    text::{
        atlas::GlyphAtlas,
        edit::TextEditor,
        shaper::{ShapedParagraph, TextContent, TextShaper, TextSpan, TextStore, TextStyle},
    },
    tooltip::{
        TooltipContent, TooltipController, TooltipSource, TooltipStyle, dismiss_tooltip,
        refresh_active_tooltip, resolve_tooltip_content, sync_tooltip_after_hover,
        sync_tooltip_source_change, sync_tooltip_style_change, tick_tooltip,
    },
    tree::{
        ChartNodeId, DirtyFlags, DomTree, FocusPolicy, HitboxList, ImageNodeId, LayoutGeometry,
        NodeId, NodeKind, ScrollAxes, ScrollState, ScrollStore, TextNodeId, WindowId,
    },
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DamageState {
    Empty,
    Partial([f32; 4]),
    Full,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LocalLayer {
    #[default]
    Base = 0,
    Raised = 1,
    Overlay = 2,
    Hud = 3,
}

pub type ScrollObserver = Box<dyn FnMut(&ScrollState, &mut Window)>;
pub type LayoutObserver = Box<dyn FnMut(&LayoutGeometry, &mut Window)>;

const PORTAL_ROOT_Z_INDEX: i32 = 100_000;
#[derive(Clone, Debug)]
pub struct FramePacer {
    refresh_hz: f64,
    last_frame_s: Option<f64>,
    redraw_requested: bool,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new(60.0)
    }
}

impl FramePacer {
    pub fn new(hz: f64) -> Self {
        Self {
            refresh_hz: if hz.is_finite() && hz >= 24.0 {
                hz
            } else {
                60.0
            },
            last_frame_s: None,
            redraw_requested: true,
        }
    }
    pub fn refresh_rate_hz(&self) -> f64 {
        self.refresh_hz
    }
    pub fn set_refresh_rate_hz(&mut self, hz: f64) {
        self.refresh_hz = if hz.is_finite() && hz >= 24.0 {
            hz
        } else {
            60.0
        };
    }
    pub fn is_active(&self) -> bool {
        self.redraw_requested
    }
    pub fn request_redraw(&mut self) {
        self.redraw_requested = true;
    }
    pub fn next_deadline_s(&self, now_s: f64, anim: bool) -> Option<f64> {
        if !now_s.is_finite() || !(self.redraw_requested || anim) {
            return None;
        }
        let dt = 1.0 / self.refresh_hz;
        if self.redraw_requested && self.last_frame_s.is_none_or(|l| now_s - l >= dt) {
            Some(now_s)
        } else {
            Some((self.last_frame_s.unwrap_or(now_s) + dt).max(now_s))
        }
    }
    pub fn record_rendered(&mut self, now_s: f64, _: f64) {
        if now_s.is_finite() {
            (self.last_frame_s, self.redraw_requested) = (Some(now_s), false);
        }
    }
}

const SK_PRESSED: u8 = 1;
const SK_HOVERED: u8 = 2;
const SK_FOCUSED: u8 = 4;
const SK_FOCUS_VIS: u8 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutReport {
    pub roots_computed: usize,
    pub nodes_snapped: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameOutcome {
    pub frame_index: u64,
    pub did_cascade: bool,
    pub did_layout: bool,
    pub did_paint: bool,
    pub did_render: bool,
    pub motion_only_update: bool,
    pub idle: bool,
    pub damage_rect: Option<[f32; 4]>,
    pub layout_report: LayoutReport,
    pub render_stats: RenderStats,
}

pub struct Window {
    id: WindowId,
    title: String,
    tree: DomTree,
    portal_root: NodeId,
    portal_seq: i32,
    layout: LayoutStore,
    scroll: ScrollStore,
    scroll_observers: AHashMap<NodeId, Vec<ScrollObserver>>,
    layout_observers: AHashMap<NodeId, Vec<LayoutObserver>>,
    layout_observer_last: AHashMap<NodeId, LayoutGeometry>,
    texts: TextStore,
    charts: ChartStore,
    images: AHashMap<NodeId, ImageContent>,
    editors: AHashMap<NodeId, TextEditor>,
    state_styles: AHashMap<NodeId, NodeStateStyle>,
    timeline: AnimationTimeline,
    motion: MotionTable,
    interaction: InteractionEngine,
    tooltip: TooltipController,
    a11y: A11yProjector,
    display_list: DisplayList,
    hitboxes: HitboxList,
    pacer: FramePacer,
    viewport: LogicalSize,
    scale: ScaleFactor,
    clear_color: Color,
    canvas_backdrop: Option<CanvasBackdrop>,
    backdrop_dirty: bool,
    last_render_stats: RenderStats,
    frame_index: u64,
    clipboard: Box<dyn Clipboard>,
    applied_states: AHashMap<NodeId, u8>,
    editor_layouts: AHashMap<NodeId, Arc<ShapedParagraph>>,
    text_to_editor: AHashMap<NodeId, NodeId>,
    deferred_removals: Vec<(NodeId, AnimationHandle)>,
    node_scopes: AHashMap<NodeId, ScopeId>,
    pending_disposed_scopes: Vec<ScopeId>,
    caret_reset_s: f64,
    last_caret_visible: bool,
    scene_dirty: bool,
    motion_dirty: bool,
    motion_present_pending: bool,
    has_ever_painted: bool,
    reconcile_dirty: bool,
    locale: Option<SmolStr>,
}

pub(crate) struct PreparedFirstFrame {
    did_cascade: bool,
    did_layout: bool,
    layout_report: LayoutReport,
    vp: [u32; 2],
}

impl Window {
    pub fn new(
        id: WindowId,
        title: impl Into<String>,
        viewport: LogicalSize,
        scale: ScaleFactor,
    ) -> Self {
        let title = title.into();
        let a11y = A11yProjector::new(title.clone());
        let mut tree = DomTree::new(id);
        let root = tree.root();
        let portal_root = tree
            .create_node(
                root,
                NodeKind::Box,
                Rc::new(LayoutStyle::default().absolute().inset_all(px(0.0)).fill()),
                VisualStyle::default_arc(),
            )
            .expect("portal root");
        let r = tree.rare_mut(portal_root).expect("portal root rare");
        r.z_index = PORTAL_ROOT_Z_INDEX;
        r.pointer_transparent = true;
        Self {
            id,
            title,
            tree,
            portal_root,
            portal_seq: 0,
            layout: LayoutStore::default(),
            scroll: ScrollStore::default(),
            scroll_observers: AHashMap::new(),
            layout_observers: AHashMap::new(),
            layout_observer_last: AHashMap::new(),
            texts: TextStore::default(),
            charts: ChartStore::default(),
            images: AHashMap::new(),
            editors: AHashMap::new(),
            state_styles: AHashMap::new(),
            timeline: AnimationTimeline::default(),
            motion: MotionTable::default(),
            interaction: InteractionEngine::default(),
            tooltip: TooltipController::default(),
            a11y,
            display_list: DisplayList::default(),
            hitboxes: HitboxList::default(),
            pacer: FramePacer::default(),
            viewport,
            scale,
            clear_color: Color::hex(0x0B0F17),
            canvas_backdrop: None,
            backdrop_dirty: false,
            last_render_stats: RenderStats::default(),
            frame_index: 0,
            clipboard: Box::new(String::new()),
            applied_states: AHashMap::new(),
            editor_layouts: AHashMap::new(),
            text_to_editor: AHashMap::new(),
            deferred_removals: Vec::new(),
            node_scopes: AHashMap::new(),
            pending_disposed_scopes: Vec::new(),
            caret_reset_s: 0.0,
            last_caret_visible: true,
            scene_dirty: true,
            motion_dirty: false,
            motion_present_pending: false,
            has_ever_painted: false,
            reconcile_dirty: true,
            locale: None,
        }
    }

    pub(crate) fn set_clipboard(&mut self, c: Box<dyn Clipboard>) {
        self.clipboard = c;
    }
    pub fn id(&self) -> WindowId {
        self.id
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
        self.a11y.set_window_title(self.title.clone());
        let root = self.tree.root();
        self.tree.mark_dirty(root, DirtyFlags::A11Y);
    }
    pub fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }
    pub fn set_locale(&mut self, locale: Option<&str>) -> bool {
        let next = locale
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SmolStr::from);
        if self.locale == next {
            return false;
        }
        self.locale = next;
        let root = self.tree.root();
        self.tree
            .mark_dirty(root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        self.tree.dirty.layout_dirty = true;
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        true
    }
    pub const fn viewport(&self) -> LogicalSize {
        self.viewport
    }
    pub const fn scale(&self) -> ScaleFactor {
        self.scale
    }
    pub const fn clear_color(&self) -> Color {
        self.clear_color
    }
    pub fn set_clear_color(&mut self, color: Color) {
        if self.clear_color != color {
            self.clear_color = color;
            self.tree.dirty.full_paint = true;
            self.mark_scene_dirty();
        }
    }
    pub const fn canvas_backdrop(&self) -> Option<&CanvasBackdrop> {
        self.canvas_backdrop.as_ref()
    }
    pub fn set_canvas_backdrop(&mut self, backdrop: Option<CanvasBackdrop>) {
        if self.canvas_backdrop != backdrop {
            self.canvas_backdrop = backdrop;
            self.backdrop_dirty = true;
            self.pacer.request_redraw();
        }
    }
    pub const fn frame_index(&self) -> u64 {
        self.frame_index
    }
    pub const fn last_render_stats(&self) -> RenderStats {
        self.last_render_stats
    }
    pub const fn root(&self) -> NodeId {
        self.tree.root()
    }
    pub const fn portal_root(&self) -> NodeId {
        self.portal_root
    }
    pub fn is_alive(&self, node: NodeId) -> bool {
        self.tree.is_alive(node)
    }
    pub const fn live_node_count(&self) -> usize {
        self.tree.live_count()
    }
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.tree.parent(node)
    }
    pub fn children(&self, node: NodeId) -> Vec<NodeId> {
        self.tree.children_slice(node).to_vec()
    }
    pub fn first_child(&self, node: NodeId) -> Option<NodeId> {
        self.tree.first_child(node)
    }
    pub fn next_sibling(&self, node: NodeId) -> Option<NodeId> {
        self.tree.next_sibling(node)
    }
    pub fn create_box(
        &mut self,
        parent: NodeId,
        layout: LayoutStyle,
        visual: VisualStyle,
    ) -> Result<NodeId, NodeError> {
        self.create_node(parent, NodeKind::Box, Rc::new(layout), Arc::new(visual))
    }
    pub fn create_text(
        &mut self,
        parent: NodeId,
        id: TextNodeId,
        layout: LayoutStyle,
        visual: VisualStyle,
        content: TextContent,
    ) -> Result<NodeId, NodeError> {
        let node = self.create_node(
            parent,
            NodeKind::Text(id),
            Rc::new(layout),
            Arc::new(visual),
        )?;
        self.set_text_content(node, content);
        Ok(node)
    }
    pub fn create_chart(
        &mut self,
        parent: NodeId,
        id: ChartNodeId,
        layout: LayoutStyle,
        visual: VisualStyle,
        content: ChartContent,
    ) -> Result<NodeId, NodeError> {
        let node = self.create_node(
            parent,
            NodeKind::Chart(id),
            Rc::new(layout),
            Arc::new(visual),
        )?;
        self.set_chart(node, content);
        Ok(node)
    }
    pub fn create_image(
        &mut self,
        parent: NodeId,
        id: ImageNodeId,
        layout: LayoutStyle,
        visual: VisualStyle,
        content: ImageContent,
    ) -> Result<NodeId, NodeError> {
        let node = self.create_node(
            parent,
            NodeKind::Image(id),
            Rc::new(layout),
            Arc::new(visual),
        )?;
        self.set_image(node, content);
        Ok(node)
    }
    pub fn mount_brand_loader(
        &mut self,
        parent: NodeId,
        layout: LayoutStyle,
    ) -> Result<NodeId, NodeError> {
        self.create_node(
            parent,
            NodeKind::BrandLoader,
            Rc::new(layout),
            VisualStyle::default_arc(),
        )
    }
    pub fn reparent(&mut self, child: NodeId, new_parent: NodeId) -> Result<(), NodeError> {
        self.tree.reparent(child, new_parent)?;
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        Ok(())
    }
    pub fn reorder_child(
        &mut self,
        parent: NodeId,
        child: NodeId,
        target_index: usize,
    ) -> Result<bool, NodeError> {
        let moved = self.tree.reorder_child(parent, child, target_index)?;
        if moved {
            self.tree.dirty.full_paint = true;
            self.mark_scene_dirty();
        }
        Ok(moved)
    }
    pub fn clear_children(&mut self, parent: NodeId) {
        let children = self.children(parent);
        for child in children {
            if child != self.portal_root {
                self.remove_node(child);
            }
        }
    }
    pub fn set_layout_style(
        &mut self,
        node: NodeId,
        style: LayoutStyle,
    ) -> Result<bool, NodeError> {
        let changed = self.tree.set_layout_style(node, Rc::new(style))?;
        if changed {
            self.pacer.request_redraw();
        }
        Ok(changed)
    }
    pub fn layout_style(&self, node: NodeId) -> Option<LayoutStyle> {
        self.tree.layout_style(node).map(|s| (**s).clone())
    }
    pub fn set_visual_style(
        &mut self,
        node: NodeId,
        style: VisualStyle,
    ) -> Result<bool, NodeError> {
        let changed = self.tree.set_visual_style(node, Arc::new(style))?;
        if changed {
            self.pacer.request_redraw();
        }
        Ok(changed)
    }
    pub fn visual_style(&self, node: NodeId) -> Option<VisualStyle> {
        self.tree.visual_style(node).map(|s| (**s).clone())
    }
    pub fn set_inherited_patch(
        &mut self,
        node: NodeId,
        patch: InheritedPatch,
    ) -> Result<bool, NodeError> {
        let changed = self.tree.set_inherited_patch(node, patch)?;
        if changed {
            self.pacer.request_redraw();
        }
        Ok(changed)
    }
    pub fn merge_inherited_patch(
        &mut self,
        node: NodeId,
        patch: InheritedPatch,
    ) -> Result<bool, NodeError> {
        let changed = self.tree.merge_inherited_patch(node, patch)?;
        if changed {
            self.pacer.request_redraw();
        }
        Ok(changed)
    }
    pub fn node_geometry(&self, node: NodeId) -> Option<LayoutGeometry> {
        self.tree.geometry(node)
    }
    pub fn node_rect(&self, node: NodeId) -> Option<LogicalRect> {
        self.tree.geometry(node).map(|g| g.world_rect)
    }
    pub fn snapped_device_rect(&self, node: NodeId) -> Option<[i32; 4]> {
        let geom = self.tree.geometry(node)?;
        let (_, dev) = self.scale.snap_rect(geom.world_rect);
        let w = dev[2] - dev[0];
        let h = dev[3] - dev[1];
        (w > 0 && h > 0).then_some([dev[0], dev[1], w, h])
    }
    pub fn set_local_layer(&mut self, node: NodeId, layer: LocalLayer) {
        if node == self.portal_root {
            return;
        }
        self.set_z_index(node, layer as i32);
    }
    pub(crate) fn set_z_index(&mut self, node: NodeId, z: i32) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.z_index = z;
            self.tree.mark_dirty(node, DirtyFlags::PAINT);
        }
    }
    pub fn set_focus_policy(&mut self, node: NodeId, policy: FocusPolicy) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.focus_policy = policy;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn focus_policy(&self, node: NodeId) -> FocusPolicy {
        self.tree
            .rare(node)
            .map_or(FocusPolicy::None, |r| r.focus_policy)
    }
    pub fn set_pointer_transparent(&mut self, node: NodeId, transparent: bool) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.pointer_transparent = transparent;
            self.tree.mark_dirty(node, DirtyFlags::PAINT);
        }
    }
    pub fn is_pointer_transparent(&self, node: NodeId) -> bool {
        self.tree.rare(node).is_some_and(|r| r.pointer_transparent)
    }
    pub fn a11y_role(&self, node: NodeId) -> Option<Role> {
        self.tree.rare(node).and_then(|r| r.a11y_role)
    }
    pub fn is_popup_root(&self, node: NodeId) -> bool {
        self.tree.rare(node).is_some_and(|r| r.is_popup_root)
    }
    pub fn is_same_or_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        self.tree.is_same_or_ancestor(ancestor, node)
    }
    pub(crate) fn set_popup_root(&mut self, node: NodeId, is_popup_root: bool) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.is_popup_root = is_popup_root;
            self.tree
                .mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y(
        &mut self,
        node: NodeId,
        role: Role,
        label: impl Into<SmolStr>,
        value: Option<SmolStr>,
    ) {
        self.set_a11y_inner(node, role, label.into(), value);
    }
    fn set_a11y_inner(&mut self, node: NodeId, role: Role, label: SmolStr, value: Option<SmolStr>) {
        if let Ok(r) = self.tree.rare_mut(node) {
            (r.a11y_role, r.a11y_label, r.a11y_value) = (Some(role), Some(label), value);
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn a11y_label(&self, node: NodeId) -> Option<&str> {
        self.tree.rare(node).and_then(|r| r.a11y_label.as_deref())
    }
    pub fn a11y_value(&self, node: NodeId) -> Option<&str> {
        self.tree.rare(node).and_then(|r| r.a11y_value.as_deref())
    }
    pub fn set_a11y_label(&mut self, node: NodeId, label: impl Into<SmolStr>) {
        self.set_a11y_label_inner(node, label.into());
    }
    fn set_a11y_label_inner(&mut self, node: NodeId, label: SmolStr) {
        if let Ok(r) = self.tree.rare_mut(node)
            && r.a11y_label.as_ref() != Some(&label)
        {
            r.a11y_label = Some(label);
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_value(&mut self, node: NodeId, value: Option<SmolStr>) {
        if let Ok(r) = self.tree.rare_mut(node)
            && r.a11y_value != value
        {
            r.a11y_value = value;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_hidden(&mut self, node: NodeId, hidden: bool) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.a11y_hidden = hidden;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_toggled(&mut self, node: NodeId, toggled: Option<Toggled>) {
        if let Ok(r) = self.tree.rare_mut(node)
            && r.a11y_toggled != toggled
        {
            r.a11y_toggled = toggled;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_expanded(&mut self, node: NodeId, expanded: Option<bool>) {
        if let Ok(r) = self.tree.rare_mut(node)
            && r.a11y_expanded != expanded
        {
            r.a11y_expanded = expanded;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_selected(&mut self, node: NodeId, selected: Option<bool>) {
        if let Ok(r) = self.tree.rare_mut(node)
            && r.a11y_selected != selected
        {
            r.a11y_selected = selected;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_multiselectable(&mut self, node: NodeId, multiselectable: bool) {
        if let Ok(r) = self.tree.rare_mut(node)
            && r.a11y_multiselectable != multiselectable
        {
            r.a11y_multiselectable = multiselectable;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_modal(&mut self, node: NodeId, modal: bool) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.a11y_modal = modal;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_a11y_numeric(&mut self, node: NodeId, numeric: Option<(f64, f64, f64)>) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.a11y_numeric = numeric;
            self.tree.mark_dirty(node, DirtyFlags::A11Y);
        }
    }
    pub fn set_tooltip(&mut self, node: NodeId, text: Option<SmolStr>) {
        let content = text.filter(|t| !t.is_empty()).map(TooltipContent::plain);
        self.set_tooltip_content(node, content);
    }
    pub fn set_tooltip_content(&mut self, node: NodeId, content: Option<TooltipContent>) {
        let normalized = content.filter(|c| !c.is_empty());
        if let Ok(r) = self.tree.rare_mut(node) {
            let unchanged = match (&r.tooltip, &normalized) {
                (None, None) => true,
                (Some(TooltipSource::Static(prev)), Some(next)) => prev == next,
                _ => false,
            };
            if unchanged {
                return;
            }
            r.tooltip = normalized.map(TooltipSource::Static);
        } else {
            return;
        }
        sync_tooltip_source_change(self, node);
    }
    pub fn set_dynamic_tooltip(
        &mut self,
        node: NodeId,
        builder: impl Fn() -> Option<TooltipContent> + 'static,
    ) {
        self.set_dynamic_tooltip_rc(node, Rc::new(builder));
    }
    fn set_dynamic_tooltip_rc(&mut self, node: NodeId, builder: crate::tooltip::TooltipBuilder) {
        if let Ok(r) = self.tree.rare_mut(node) {
            r.tooltip = Some(TooltipSource::Dynamic(builder));
        } else {
            return;
        }
        sync_tooltip_source_change(self, node);
    }
    pub fn clear_tooltip(&mut self, node: NodeId) {
        if let Ok(r) = self.tree.rare_mut(node) {
            if r.tooltip.is_none() {
                return;
            }
            r.tooltip = None;
        } else {
            return;
        }
        sync_tooltip_source_change(self, node);
    }
    pub fn refresh_active_tooltip(&mut self) {
        refresh_active_tooltip(self);
    }
    pub fn tooltip(&self, node: NodeId) -> Option<&str> {
        self.tree
            .rare(node)
            .and_then(|r| r.tooltip.as_ref())
            .and_then(TooltipSource::static_text)
    }
    pub fn resolve_tooltip(&self, node: NodeId) -> Option<TooltipContent> {
        resolve_tooltip_content(self, node)
    }
    pub fn set_tooltip_style(&mut self, style: TooltipStyle) {
        if self.tooltip.style() == style {
            return;
        }
        self.tooltip.set_style(style);
        sync_tooltip_style_change(self);
    }
    pub fn active_tooltip(&self) -> Option<(NodeId, NodeId)> {
        self.tooltip.active()
    }
    pub fn active_tooltip_label(&self) -> Option<NodeId> {
        self.tooltip.active_label()
    }
    pub fn next_timer_deadline_s(&self) -> Option<f64> {
        self.tooltip.next_deadline_s()
    }
    pub fn next_wake_deadline_s(&self, now_s: f64) -> Option<f64> {
        if !now_s.is_finite() {
            return None;
        }
        let mut earliest = self.pacer.next_deadline_s(now_s, self.needs_work());
        if let Some(td) = self.tooltip.next_deadline_s() {
            earliest = Some(earliest.map_or(td, |e| e.min(td)));
        }
        let has_focused_editor = self
            .interaction
            .focus
            .focused()
            .is_some_and(|f| self.editors.contains_key(&f));
        if has_focused_editor && !self.timeline.reduce_motion() {
            let elapsed = (now_s - self.caret_reset_s).max(0.0);
            let step = (elapsed / 0.53) as u64;
            let caret_dl = self.caret_reset_s + (step + 1) as f64 * 0.53;
            earliest = Some(earliest.map_or(caret_dl, |e| e.min(caret_dl)));
        }
        earliest
    }
    pub fn mark_layout_dirty(&mut self, node: NodeId) {
        self.tree.mark_dirty(
            node,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.pacer.request_redraw();
    }
    pub fn mark_paint_dirty(&mut self, node: NodeId) {
        self.tree.mark_dirty(node, DirtyFlags::PAINT);
        self.pacer.request_redraw();
    }
    pub fn set_text(&mut self, node: NodeId, text: impl Into<SmolStr>) -> bool {
        let changed = self.texts.set_plain(node, text);
        if changed {
            self.tree.mark_dirty(
                node,
                DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
            );
            self.pacer.request_redraw();
        }
        changed
    }
    pub fn set_text_content(&mut self, node: NodeId, content: TextContent) {
        self.texts.set(node, content);
        self.tree.mark_dirty(
            node,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.pacer.request_redraw();
    }
    pub fn set_text_paint_only(&mut self, node: NodeId, text: impl Into<SmolStr>) -> bool {
        self.set_text_paint_only_inner(node, text.into())
    }
    fn set_text_paint_only_inner(&mut self, node: NodeId, text: SmolStr) -> bool {
        let changed = self.texts.set_plain(node, text);
        if changed {
            self.tree
                .mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
            self.pacer.request_redraw();
        }
        changed
    }
    pub fn set_text_content_paint_only(&mut self, node: NodeId, mut content: TextContent) -> bool {
        if let Some(prev) = self.texts.get(node) {
            if prev.text == content.text
                && prev.spans == content.spans
                && prev.style_override == content.style_override
            {
                return false;
            }
            content.version = prev.version.wrapping_add(1);
        } else {
            content.version = 1;
        }
        self.texts.set(node, content);
        self.tree
            .mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
        self.pacer.request_redraw();
        true
    }
    pub(crate) fn update_text_spans_paint_only(&mut self, node: NodeId, spans: Vec<TextSpan>) {
        if let Some(content) = self.texts.get_mut(node) {
            if content.spans == spans {
                return;
            }
            content.spans = spans;
            content.version = content.version.wrapping_add(1);
            self.tree.mark_dirty(node, DirtyFlags::PAINT);
            self.pacer.request_redraw();
        }
    }
    pub fn set_text_color(&mut self, node: NodeId, color: Color) {
        if let Some(content) = self.texts.get_mut(node) {
            let style = content.style_override.get_or_insert_with(Default::default);
            if style.color == color {
                return;
            }
            style.color = color;
            self.tree.mark_dirty(node, DirtyFlags::PAINT);
            self.pacer.request_redraw();
        }
    }
    pub fn text(&self, node: NodeId) -> Option<&str> {
        self.texts.get(node).map(|c| c.text.as_str())
    }
    pub fn text_content(&self, node: NodeId) -> Option<&TextContent> {
        self.texts.get(node)
    }
    pub fn chart_content(&self, node: NodeId) -> Option<&ChartContent> {
        self.charts.get(node)
    }
    pub fn set_chart(&mut self, node: NodeId, content: ChartContent) {
        self.charts.set(node, content);
        self.tree.mark_dirty(node, DirtyFlags::PAINT);
        self.pacer.request_redraw();
    }
    pub fn image_content(&self, node: NodeId) -> Option<&ImageContent> {
        self.images.get(&node)
    }
    pub fn set_image(&mut self, node: NodeId, content: ImageContent) {
        if self.images.get(&node).is_some_and(|prev| {
            prev.resource_id == content.resource_id
                && prev.fit == content.fit
                && prev.tint == content.tint
                && Arc::ptr_eq(&prev.image, &content.image)
        }) {
            return;
        }
        self.images.insert(node, content);
        self.tree.mark_dirty(node, DirtyFlags::PAINT);
        self.pacer.request_redraw();
    }
    pub fn insert_editor(&mut self, node: NodeId, editor: TextEditor) {
        self.editors.insert(node, editor);
        self.tree
            .mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
    }
    pub fn editor(&self, node: NodeId) -> Option<&TextEditor> {
        self.editors.get(&node)
    }
    pub fn editor_text(&self, node: NodeId) -> Option<String> {
        self.editors.get(&node).map(TextEditor::text)
    }
    pub fn enable_scroll(&mut self, node: NodeId, axes: ScrollAxes) {
        self.scroll.set_scroll(node, axes);
        self.tree.mark_dirty(
            node,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
    }
    pub fn scroll_offset(&self, node: NodeId) -> LogicalPoint {
        self.scroll.offset(node)
    }
    pub fn set_scroll_offset(&mut self, node: NodeId, offset: LogicalPoint) -> bool {
        let Some(st) = self.scroll.get_mut(node) else {
            return false;
        };
        let prev = st.offset;
        st.offset = offset;
        st.clamp();
        let changed =
            (st.offset.x.0 - prev.x.0).abs() > 1e-4 || (st.offset.y.0 - prev.y.0).abs() > 1e-4;
        if changed {
            self.scroll.mark_mutated(node);
            self.tree
                .mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
            self.mark_scene_dirty();
            self.flush_scroll_observers();
        }
        changed
    }
    pub fn restore_scroll_offset(&mut self, node: NodeId, offset: LogicalPoint) {
        if let Some(st) = self.scroll.get_mut(node) {
            st.offset = offset;
            self.scroll.mark_mutated(node);
            self.tree
                .mark_dirty(node, DirtyFlags::PAINT | DirtyFlags::A11Y);
            self.mark_scene_dirty();
            self.flush_scroll_observers();
        }
    }
    pub fn on_scroll_change(
        &mut self,
        node: NodeId,
        observer: impl FnMut(&ScrollState, &mut Window) + 'static,
    ) {
        self.register_scroll_observer(node, Box::new(observer));
    }
    fn register_scroll_observer(&mut self, node: NodeId, observer: ScrollObserver) {
        if self.tree.is_alive(node) {
            self.scroll_observers
                .entry(node)
                .or_default()
                .push(observer);
        }
    }
    pub(crate) fn flush_scroll_observers(&mut self) {
        let mutated = self.scroll.take_mutated();
        if mutated.is_empty() || self.scroll_observers.is_empty() {
            return;
        }
        for node in mutated {
            let Some(state) = self.scroll.get(node).cloned() else {
                continue;
            };
            let Some(mut list) = self.scroll_observers.remove(&node) else {
                continue;
            };
            for obs in &mut list {
                obs(&state, self);
            }
            if self.tree.is_alive(node) {
                if let Some(existing) = self.scroll_observers.get_mut(&node) {
                    list.append(existing);
                    *existing = list;
                } else {
                    self.scroll_observers.insert(node, list);
                }
            }
        }
    }
    pub fn on_layout_change(
        &mut self,
        node: NodeId,
        observer: impl FnMut(&LayoutGeometry, &mut Window) + 'static,
    ) {
        self.register_layout_observer(node, Box::new(observer));
    }
    fn register_layout_observer(&mut self, node: NodeId, observer: LayoutObserver) {
        if self.tree.is_alive(node) {
            self.layout_observers
                .entry(node)
                .or_default()
                .push(observer);
        }
    }
    pub(crate) fn flush_layout_observers(&mut self) {
        if self.layout_observers.is_empty() {
            return;
        }
        let keys: Vec<NodeId> = self.layout_observers.keys().copied().collect();
        for node in keys {
            let Some(geom) = self.tree.geometry(node) else {
                continue;
            };
            if self.layout_observer_last.get(&node) == Some(&geom) {
                continue;
            }
            self.layout_observer_last.insert(node, geom);
            let mut list = self
                .layout_observers
                .remove(&node)
                .expect("layout observer present");
            for obs in &mut list {
                obs(&geom, self);
            }
            if self.tree.is_alive(node) {
                if let Some(existing) = self.layout_observers.get_mut(&node) {
                    list.append(existing);
                    *existing = list;
                } else {
                    self.layout_observers.insert(node, list);
                }
            }
        }
    }
    pub fn scroll_max_offset(&self, node: NodeId) -> LogicalPoint {
        self.scroll
            .get(node)
            .map_or(LogicalPoint::ZERO, |s| s.max_offset())
    }
    pub fn scroll_viewport(&self, node: NodeId) -> LogicalSize {
        self.scroll
            .get(node)
            .map_or(LogicalSize::ZERO, |s| s.viewport)
    }
    pub fn scroll_content_size(&self, node: NodeId) -> LogicalSize {
        self.scroll
            .get(node)
            .map_or(LogicalSize::ZERO, |s| s.content)
    }
    pub fn on_event(
        &mut self,
        node: NodeId,
        phase: EventPhase,
        handler: impl FnMut(&DispatchedEvent, &mut Window) -> Propagation + 'static,
    ) {
        self.interaction.on_event(node, phase, handler);
    }
    pub fn on_editor_change(&mut self, node: NodeId, handler: impl FnMut(&str) + 'static) {
        self.interaction.on_editor_change(node, handler);
    }
    pub fn focused_node(&self) -> Option<NodeId> {
        self.interaction.focus.focused()
    }
    pub fn focus_visible(&self) -> bool {
        self.interaction.focus.focus_visible()
    }
    pub fn blur_focus(&mut self) -> bool {
        let prev = self.interaction.focus.focused();
        if !self.interaction.focus.blur() {
            return false;
        }
        emit_focus_diff(self, prev, None);
        self.reconcile_dirty = true;
        self.touch_caret();
        true
    }
    pub(crate) fn active_focus_trap(&self) -> Option<NodeId> {
        self.interaction.focus.active_trap()
    }
    pub fn focus_trap_depth(&self) -> usize {
        self.interaction.focus.trap_depth()
    }
    pub fn open_overlay_count(&self) -> usize {
        self.interaction.popups.entries().len()
    }
    pub(crate) fn pop_focus_trap_for(&mut self, trap_root: NodeId) {
        let (prev, next) = self.interaction.focus.pop_trap(trap_root, &self.tree);
        if prev != next {
            emit_focus_diff(self, prev, next);
            self.reconcile_dirty = true;
            self.touch_caret();
        }
    }
    pub fn pointer_capture(&self) -> Option<NodeId> {
        self.interaction.pointer_capture()
    }
    pub fn is_hovered(&self, node: NodeId) -> bool {
        self.interaction.is_hovered(node)
    }
    pub fn hit_test(&self, point: LogicalPoint) -> Option<NodeId> {
        self.hitboxes.hit_test(point).map(|h| h.node)
    }
    fn next_portal_z(&mut self, layer: OverlayLayer) -> i32 {
        self.portal_seq = self.portal_seq.wrapping_add(1).clamp(1, 999);
        (layer as i32) * 1000 + self.portal_seq
    }
    pub fn mount_in_portal(
        &mut self,
        layer: OverlayLayer,
        layout: LayoutStyle,
        visual: VisualStyle,
    ) -> NodeId {
        let node = self
            .create_box(self.portal_root, layout, visual)
            .expect("portal root is live box");
        let z = self.next_portal_z(layer);
        self.set_z_index(node, z);
        node
    }
    #[allow(clippy::too_many_arguments)]
    pub fn open_floating_overlay(
        &mut self,
        owner: Option<NodeId>,
        anchor_node: Option<NodeId>,
        kind: PopupKind,
        placement: Option<PopupPlacement>,
        trap_focus: bool,
        layout: LayoutStyle,
        visual: VisualStyle,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (PopupId, NodeId) {
        dismiss_tooltip(self, false);
        let layer = if matches!(kind, PopupKind::Modal { .. })
            || self.interaction.popups.top_modal().is_some()
        {
            OverlayLayer::Modal
        } else {
            OverlayLayer::Floating
        };
        let panel = self.mount_in_portal(layer, layout, visual);
        self.set_popup_root(panel, true);
        if trap_focus {
            self.interaction.focus.push_trap(panel);
        }
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        let pid = self.interaction.popups.push_entry(
            panel,
            None,
            owner,
            anchor_node,
            layer,
            kind,
            placement,
            trap_focus,
            on_dismiss,
        );
        (pid, panel)
    }
    pub fn open_modal_overlay(
        &mut self,
        dismissible: bool,
        scrim_color: Color,
        panel_layout: LayoutStyle,
        panel_visual: VisualStyle,
        on_dismiss: Option<PopupDismissHandler>,
    ) -> (PopupId, NodeId, NodeId) {
        dismiss_tooltip(self, false);
        let scrim = self.mount_in_portal(
            OverlayLayer::Modal,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(scrim_color),
        );
        let panel = self
            .create_box(scrim, panel_layout, panel_visual)
            .expect("scrim is live box");
        self.set_popup_root(panel, true);
        self.interaction.focus.push_trap(panel);
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        let pid = self.interaction.popups.push_entry(
            panel,
            Some(scrim),
            None,
            None,
            OverlayLayer::Modal,
            PopupKind::Modal { dismissible },
            None,
            true,
            on_dismiss,
        );
        (pid, scrim, panel)
    }
    pub fn set_overlay_placement(
        &mut self,
        id: PopupId,
        anchor_node: Option<NodeId>,
        placement: Option<PopupPlacement>,
    ) {
        self.interaction
            .popups
            .set_placement(id, anchor_node, placement);
        self.mark_scene_dirty();
    }
    pub fn dismiss_overlay(&mut self, id: PopupId) -> bool {
        let closed = self.interaction.popups.take_closed(id);
        if closed.is_empty() {
            return false;
        }
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        for c in closed {
            self.pop_focus_trap_for(c.root);
            if let Some(mut f) = c.on_dismiss {
                f(c.id, self);
            } else {
                let rm = c.container.unwrap_or(c.root);
                self.remove_node(rm);
            }
        }
        true
    }
    pub fn close_overlay_immediately(&mut self, id: PopupId) -> bool {
        let closed = self.interaction.popups.take_closed(id);
        if closed.is_empty() {
            return false;
        }
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        for c in closed {
            self.pop_focus_trap_for(c.root);
            let rm = c.container.unwrap_or(c.root);
            self.remove_node(rm);
        }
        true
    }
    pub fn has_open_popups(&self) -> bool {
        !self.interaction.popups.is_empty()
    }
    pub fn top_popup_root(&self) -> Option<NodeId> {
        self.interaction.popups.entries().last().map(|e| e.root)
    }
    pub fn animate_scalar(
        &mut self,
        node: Option<NodeId>,
        property: PropertyKind,
        from: f32,
        to: f32,
        curve: TransitionCurve,
        delay_s: f64,
    ) -> AnimationHandle {
        self.pacer.request_redraw();
        let handle = self
            .timeline
            .start_scalar(node, property, from, to, curve, delay_s);
        if node.is_some() {
            self.motion_dirty = true;
        }
        handle
    }
    pub fn animate_scalar_phase_locked(
        &mut self,
        node: Option<NodeId>,
        property: PropertyKind,
        from: f32,
        to: f32,
        period_s: f64,
        easing: Easing,
    ) -> AnimationHandle {
        self.pacer.request_redraw();
        let handle = self
            .timeline
            .start_scalar_phase_locked(node, property, from, to, period_s, easing);
        if node.is_some() {
            self.motion_dirty = true;
        }
        handle
    }
    pub fn set_motion_scalar(&mut self, node: NodeId, property: PropertyKind, value: f32) -> bool {
        if !self.tree.is_alive(node) {
            return false;
        }
        let changed = self.timeline.set_scalar(node, property, value);
        if changed {
            self.motion_dirty = true;
            self.pacer.request_redraw();
        }
        changed
    }
    pub fn set_motion_rect(&mut self, node: NodeId, rect: [f32; 4]) -> bool {
        if !self.tree.is_alive(node) {
            return false;
        }
        let changed = self.timeline.set_rect(node, rect);
        self.hitboxes.update_node_rect_override(node, rect);
        if changed {
            self.motion_dirty = true;
            self.pacer.request_redraw();
        }
        changed
    }
    pub fn clear_motion_property(&mut self, node: NodeId, property: PropertyKind) -> bool {
        let changed = self.timeline.clear_property(node, property);
        if changed {
            self.motion_dirty = true;
            self.pacer.request_redraw();
        }
        changed
    }
    pub fn cancel_node_animations(&mut self, node: NodeId) {
        if self.timeline.has_any_for(node) {
            self.timeline.cancel_node(node);
            self.motion_dirty = true;
            self.pacer.request_redraw();
        }
    }
    pub fn animate_color(
        &mut self,
        node: Option<NodeId>,
        property: PropertyKind,
        from: Color,
        to: Color,
        duration_s: f64,
        easing: Easing,
        repeat: RepeatMode,
        delay_s: f64,
    ) -> AnimationHandle {
        self.pacer.request_redraw();
        let handle = self.timeline.start_color(
            node, property, from, to, duration_s, easing, repeat, delay_s,
        );
        if node.is_some() {
            self.motion_dirty = true;
        }
        handle
    }
    pub fn clock_s(&self) -> f64 {
        self.timeline.now_s()
    }
    pub fn node_motion(&self, node: NodeId) -> NodeMotionSnapshot {
        self.timeline.node_motion(node)
    }
    pub fn gpu_motion_slot(&self, node: NodeId) -> GpuMotionSlot {
        self.motion.get(self.motion.slot_of(node))
    }
    pub fn gpu_inherit_motion_slot(&self, node: NodeId) -> GpuMotionSlot {
        self.motion.get(self.motion.inherit_slot_of(node))
    }
    pub(crate) fn tree(&self) -> &DomTree {
        &self.tree
    }
    pub(crate) fn create_node(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        layout: Rc<LayoutStyle>,
        visual: Arc<VisualStyle>,
    ) -> Result<NodeId, NodeError> {
        self.mark_scene_dirty();
        self.tree.create_node(parent, kind, layout, visual)
    }
    pub(crate) fn scroll(&self) -> &ScrollStore {
        &self.scroll
    }
    pub(crate) fn texts(&self) -> &TextStore {
        &self.texts
    }
    pub(crate) fn charts_mut(&mut self) -> &mut ChartStore {
        &mut self.charts
    }
    pub(crate) fn images_mut(&mut self) -> &mut AHashMap<NodeId, ImageContent> {
        &mut self.images
    }
    pub(crate) fn editors(&self) -> &AHashMap<NodeId, TextEditor> {
        &self.editors
    }
    pub(crate) fn editors_mut(&mut self) -> &mut AHashMap<NodeId, TextEditor> {
        &mut self.editors
    }
    pub(crate) fn state_styles(&self) -> &AHashMap<NodeId, NodeStateStyle> {
        &self.state_styles
    }
    pub(crate) fn timeline(&self) -> &AnimationTimeline {
        &self.timeline
    }
    pub(crate) fn motion(&self) -> &MotionTable {
        &self.motion
    }
    pub(crate) fn motion_mut(&mut self) -> &mut MotionTable {
        &mut self.motion
    }
    pub fn pacer(&self) -> &FramePacer {
        &self.pacer
    }
    pub(crate) fn pacer_mut(&mut self) -> &mut FramePacer {
        &mut self.pacer
    }
    pub(crate) fn interaction(&self) -> &InteractionEngine {
        &self.interaction
    }
    pub(crate) fn interaction_mut(&mut self) -> &mut InteractionEngine {
        &mut self.interaction
    }
    pub(crate) fn tooltip_controller(&self) -> &TooltipController {
        &self.tooltip
    }
    pub(crate) fn tooltip_controller_mut(&mut self) -> &mut TooltipController {
        &mut self.tooltip
    }
    pub(crate) fn is_node_paintable(&self, node: NodeId) -> bool {
        self.is_paintable(node)
    }
    pub(crate) fn display_list(&self) -> &DisplayList {
        &self.display_list
    }
    pub(crate) fn display_list_mut(&mut self) -> &mut DisplayList {
        &mut self.display_list
    }
    pub(crate) fn hitboxes(&self) -> &HitboxList {
        &self.hitboxes
    }
    pub(crate) fn hitboxes_mut(&mut self) -> &mut HitboxList {
        &mut self.hitboxes
    }
    pub(crate) fn editor_layouts_mut(&mut self) -> &mut AHashMap<NodeId, Arc<ShapedParagraph>> {
        &mut self.editor_layouts
    }
    pub(crate) fn text_to_editor(&self) -> &AHashMap<NodeId, NodeId> {
        &self.text_to_editor
    }
    pub(crate) fn interaction_tree_scroll_mut(
        &mut self,
    ) -> (&mut InteractionEngine, &DomTree, &mut ScrollStore) {
        (&mut self.interaction, &self.tree, &mut self.scroll)
    }
    pub fn cancel_animation(&mut self, handle: AnimationHandle) {
        self.timeline.cancel(handle);
        self.motion_dirty = true;
    }
    pub fn animation_value(&self, handle: AnimationHandle) -> Option<AnimationValue> {
        self.timeline.value(handle)
    }
    pub fn is_animation_finished(&self, handle: AnimationHandle) -> bool {
        self.timeline.is_finished(handle)
    }
    pub fn has_active_animations(&self) -> bool {
        self.timeline.has_active_matching(|n| self.is_paintable(n))
    }
    pub fn has_active_animations_for(&self, node: NodeId) -> bool {
        self.timeline.has_active_for(node)
    }
    pub fn reduce_motion(&self) -> bool {
        self.timeline.reduce_motion()
    }
    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.timeline.set_reduce_motion(reduce);
    }
    pub fn is_a11y_active(&self) -> bool {
        self.a11y.is_active()
    }
    pub fn activate_a11y(&mut self) {
        self.a11y.activate();
        self.tree.dirty.a11y_full = true;
    }
    pub fn deactivate_a11y(&mut self) {
        self.a11y.deactivate();
    }
    pub fn build_a11y_update(&mut self) -> Option<TreeUpdate> {
        self.a11y.build_update(
            &mut self.tree,
            &self.texts,
            &self.scroll,
            &self.interaction.focus,
        )
    }
    pub fn last_a11y_update_nodes(&self) -> usize {
        self.a11y.last_update_node_count()
    }
    pub fn handle_a11y_action(&mut self, req: ActionRequest) -> bool {
        let Some(node) = from_a11y_id(&self.tree, req.target_node) else {
            return false;
        };
        if !self.tree.is_effectively_visible(node)
            || self.tree.inherited_style(node).is_some_and(|s| !s.enabled)
        {
            return false;
        }
        if self
            .interaction
            .popups
            .modal_gate_root()
            .is_some_and(|gate| !self.tree.is_same_or_ancestor(gate, node))
        {
            return false;
        }
        let handled = match req.action {
            Action::Focus => self.focus_node(node, true),
            Action::Click => {
                let _ = self.focus_node(node, true);
                let rect = self.node_screen_rect(node);
                let position = rect.center();
                dispatch_path(
                    self,
                    node,
                    RoutedEvent::Click {
                        position,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::empty(),
                        click_count: 1,
                    },
                )
            }
            Action::SetValue => match req.data {
                Some(ActionData::Value(val)) => self.set_editor_text_undoable(node, &val, true),
                _ => false,
            },
            Action::ReplaceSelectedText => match req.data {
                Some(ActionData::Value(val)) => {
                    let ts = (self.timeline.now_s() * 1000.0) as u64;
                    let chg = self.editors.get_mut(&node).is_some_and(|e| {
                        e.insert_text(&val, ts);
                        true
                    });
                    if chg {
                        self.finish_editor_edit(node, true);
                    }
                    chg
                }
                _ => false,
            },
            Action::ScrollIntoView => {
                let changed = reveal_node(&self.tree, &mut self.scroll, node);
                if changed {
                    self.tree.mark_dirty(node, DirtyFlags::A11Y);
                    self.tree.dirty.full_paint = true;
                    self.mark_scene_dirty();
                    self.flush_scroll_observers();
                }
                changed
            }
            Action::ScrollUp | Action::ScrollDown | Action::ScrollLeft | Action::ScrollRight => {
                let step = self
                    .scroll
                    .get(node)
                    .map_or(120.0, |s| s.viewport.height.0.max(40.0) * 0.8);
                let (dx, dy) = match req.action {
                    Action::ScrollUp => (0.0, -step),
                    Action::ScrollDown => (0.0, step),
                    Action::ScrollLeft => (-step, 0.0),
                    _ => (step, 0.0),
                };
                let changed = route_scroll(&self.tree, &mut self.scroll, Some(node), dx, dy);
                if changed {
                    self.tree.mark_dirty(node, DirtyFlags::A11Y);
                    self.tree.dirty.full_paint = true;
                    self.mark_scene_dirty();
                    self.flush_scroll_observers();
                }
                changed
            }
            _ => false,
        };
        if handled {
            self.reconcile_dirty = true;
            self.reconcile_interactive_states();
        }
        handled
    }
    pub fn set_clock(&mut self, now_s: f64) {
        self.timeline.sync_clock(now_s);
        self.interaction.set_clock(now_s);
    }
    pub fn bind_scope(&mut self, node: NodeId, scope: ScopeId) {
        if self.tree.is_alive(node) {
            if let Some(prev) = self.node_scopes.insert(node, scope)
                && prev != scope
            {
                self.pending_disposed_scopes.push(prev);
            }
        } else {
            self.pending_disposed_scopes.push(scope);
        }
    }
    pub fn take_disposed_scopes(&mut self) -> Vec<ScopeId> {
        std::mem::take(&mut self.pending_disposed_scopes)
    }
    pub fn viewport_px(&self) -> [u32; 2] {
        let dpr = self.scale.value().max(1.0);
        [
            (self.viewport.width.0 * dpr).round().max(1.0) as u32,
            (self.viewport.height.0 * dpr).round().max(1.0) as u32,
        ]
    }
    pub fn mark_scene_dirty(&mut self) {
        self.scene_dirty = true;
        self.pacer.request_redraw();
    }
    fn touch_caret(&mut self) {
        self.caret_reset_s = self.timeline.now_s();
        self.mark_scene_dirty();
    }
    pub(crate) fn text_style_for(
        tree: &DomTree,
        ov: Option<&TextStyle>,
        node: NodeId,
    ) -> TextStyle {
        ov.cloned().unwrap_or_else(|| {
            tree.inherited_style(node)
                .map(|s| TextStyle::from_inherited(s.as_ref()))
                .unwrap_or_default()
        })
    }
    pub fn node_screen_rect(&self, node: NodeId) -> LogicalRect {
        let mut r = self
            .tree
            .geometry(node)
            .map_or(LogicalRect::ZERO, |g| g.world_rect);
        let (sx, sy) = self.ancestor_scroll(node);
        r.origin = LogicalPoint::new(px(r.origin.x.0 - sx), px(r.origin.y.0 - sy));
        r
    }
    pub fn capture_pointer(&mut self, node: NodeId) {
        if self.tree.is_alive(node) {
            self.interaction.capture_pointer(node);
            if self.interaction.pressed_node.is_some() {
                self.interaction.pressed_node = Some(node);
            }
            self.reconcile_dirty = true;
        }
    }
    pub fn capture_pointer_with_cursor(&mut self, node: NodeId, cursor: Cursor) {
        if self.tree.is_alive(node) {
            self.interaction.capture_pointer_with_cursor(node, cursor);
            if self.interaction.pressed_node.is_some() {
                self.interaction.pressed_node = Some(node);
            }
            self.reconcile_dirty = true;
        }
    }
    pub fn release_pointer(&mut self, node: NodeId) {
        self.interaction.release_pointer(node);
        self.reconcile_dirty = true;
    }
    pub fn focus_node(&mut self, node: NodeId, kbd: bool) -> bool {
        if !self.tree.is_alive(node) {
            return false;
        }
        let prev = self.interaction.focus.focused();
        if !self.interaction.focus.focus(&self.tree, node, kbd) {
            return false;
        }
        let next = self.interaction.focus.focused();
        if prev != next {
            emit_focus_diff(self, prev, next);
            if let Some(ed) = next.and_then(|f| self.editors.get_mut(&f)) {
                ed.scroll_pending = true;
            }
            self.reconcile_dirty = true;
            self.touch_caret();
        }
        true
    }
    pub fn focus_editor_at(&mut self, node: NodeId, pt: LogicalPoint, extend: bool, clicks: u8) {
        if !self.tree.is_alive(node) {
            return;
        }
        self.focus_node(node, false);
        if self.editors.contains_key(&node) {
            self.capture_pointer(node);
            self.apply_editor_hit(node, pt, extend, clicks);
        }
        self.touch_caret();
    }
    fn finish_editor_edit(&mut self, node: NodeId, emit: bool) {
        self.sync_editor_visuals(node);
        if emit && let Some(next) = self.editors.get(&node).map(TextEditor::text) {
            self.interaction.emit_editor_change(node, &next);
        }
        self.touch_caret();
    }
    pub fn clear_editor(&mut self, node: NodeId, refocus: bool) {
        if !self.tree.is_alive(node) {
            return;
        }
        let ts = (self.timeline.now_s() * 1000.0) as u64;
        if self.editors.get_mut(&node).is_some_and(|e| e.clear(ts)) {
            self.finish_editor_edit(node, true);
        }
        if refocus {
            self.focus_node(node, false);
        }
        self.touch_caret();
    }
    pub fn set_editor_text_undoable(&mut self, node: NodeId, text: &str, emit: bool) -> bool {
        let ts = (self.timeline.now_s() * 1000.0) as u64;
        let chg = self.tree.is_alive(node)
            && self
                .editors
                .get_mut(&node)
                .is_some_and(|e| e.set_text_undoable(text, ts));
        if chg {
            self.finish_editor_edit(node, emit);
        }
        chg
    }
    pub fn state_style(&self, node: NodeId) -> Option<&NodeStateStyle> {
        self.state_styles.get(&node)
    }
    pub(crate) fn resolved_state_shadow(&self, node: NodeId) -> Option<ShadowStyle> {
        let style = self.state_styles.get(&node)?;
        let key = self.applied_states.get(&node).copied().unwrap_or(0);
        resolve_target(style, key).shadow
    }
    pub fn set_state_style(&mut self, node: NodeId, style: NodeStateStyle) {
        if !self.tree.is_alive(node) {
            return;
        }
        if self.state_styles.get(&node) == Some(&style) {
            return;
        }
        let prev_state = self.applied_states.get(&node).copied().unwrap_or(0);
        if prev_state == 0 {
            if self.timeline.has_any_for(node) {
                let _ = self.timeline.clear_property(node, PropertyKind::Fill);
                let _ = self
                    .timeline
                    .clear_property(node, PropertyKind::BorderColor);
                self.motion_dirty = true;
            }
        } else {
            let next_tgt = resolve_target(&style, prev_state);
            let cur = self.timeline.node_motion(node);
            match next_tgt.fill {
                Some(col) => {
                    let _ = self.timeline.start_color(
                        Some(node),
                        PropertyKind::Fill,
                        cur.fill.unwrap_or(col),
                        col,
                        0.0,
                        Easing::Linear,
                        RepeatMode::Once,
                        0.0,
                    );
                }
                None => {
                    let _ = self.timeline.clear_property(node, PropertyKind::Fill);
                }
            }
            match next_tgt.border_color {
                Some(col) => {
                    let _ = self.timeline.start_color(
                        Some(node),
                        PropertyKind::BorderColor,
                        cur.border_color.unwrap_or(col),
                        col,
                        0.0,
                        Easing::Linear,
                        RepeatMode::Once,
                        0.0,
                    );
                }
                None => {
                    let _ = self
                        .timeline
                        .clear_property(node, PropertyKind::BorderColor);
                }
            }
            self.motion_dirty = true;
        }
        self.state_styles.insert(node, style);
        self.applied_states.entry(node).or_default();
        self.reconcile_dirty = true;
        self.tree.mark_dirty(node, DirtyFlags::PAINT);
        self.pacer.request_redraw();
    }

    fn set_world_origin(&mut self, node: NodeId, origin: LogicalPoint) {
        let po = self
            .tree
            .parent(node)
            .and_then(|p| self.tree.geometry(p))
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let loc = LogicalPoint::new(px(origin.x.0 - po.x.0), px(origin.y.0 - po.y.0));
        self.tree.set_layout_inset_silent(node, loc);
        let dpr = self.scale.value().max(1.0);
        self.layout.sync_silent_location(
            &self.tree,
            node,
            (loc.x.0 * dpr).round(),
            (loc.y.0 * dpr).round(),
            dpr,
        );
    }

    pub(crate) fn shift_positioned_subtree(&mut self, node: NodeId, origin: LogicalPoint) {
        self.set_world_origin(node, origin);
        let Some(g) = self.tree.geometry(node) else {
            return;
        };
        let dpr = self.scale.value().max(1.0);
        let (dx, dy) = (
            (origin.x.0 * dpr).round() - g.physical_rect[0],
            (origin.y.0 * dpr).round() - g.physical_rect[1],
        );
        if dx.abs() <= 0.5 && dy.abs() <= 0.5 {
            return;
        }
        let mut stack = vec![node];
        while let Some(d) = stack.pop() {
            let mut dg = self
                .tree
                .geometry(d)
                .expect("positioned descendant geometry");
            shift_geom(&mut dg, dx, dy, dpr);
            self.tree.set_geometry(d, dg);
            if d != node {
                self.layout.shift_descendant_parent_origins(d, dx, dy);
            }
            stack.extend(self.tree.children(d));
        }
    }

    pub fn schedule_exit_removal(&mut self, node: NodeId, handle: AnimationHandle) {
        if !self.tree.is_alive(node) {
            return;
        }
        self.interaction
            .popups
            .remove_matching(|r| self.tree.is_same_or_ancestor(node, r));
        self.interaction.on_node_removed(&self.tree, node);
        if self.timeline.reduce_motion() || self.timeline.is_finished(handle) {
            return self.remove_node(node);
        }
        let auto = taffy::style::LengthPercentageAuto::auto();
        if self.tree.layout_style(node).is_some_and(|ls| {
            ls.taffy.position == taffy::style::Position::Absolute
                && ls.taffy.inset.right == auto
                && ls.taffy.inset.bottom == auto
        }) && let Some(g) = self.tree.geometry(node)
        {
            self.set_world_origin(node, g.world_rect.origin);
        }
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            let r = self.tree.rare_mut(n).expect("alive descendant");
            (
                r.pointer_transparent,
                r.focus_policy,
                r.a11y_role,
                r.a11y_label,
                r.a11y_value,
            ) = (true, FocusPolicy::None, None, None, None);
            stack.extend(self.tree.children(n));
        }
        self.deferred_removals.retain(|&(n, _)| n != node);
        self.deferred_removals.push((node, handle));
        self.mark_scene_dirty();
    }

    pub fn set_editor_text(&mut self, node: NodeId, text: &str) {
        if let Some(e) = self.editors.get_mut(&node) {
            e.set_text(text);
            self.sync_editor_visuals(node);
            self.touch_caret();
        }
    }

    pub fn sync_editor_visuals(&mut self, node: NodeId) {
        let Some(e) = self.editors.get(&node) else {
            return;
        };
        let target = e.target_text_node.unwrap_or(node);
        let (display, spans) = e.display_text_and_spans();
        let a11y_val = if e.is_masked() {
            SmolStr::from(&display)
        } else {
            SmolStr::from(e.text())
        };
        let mut c = self.texts.get(target).cloned().unwrap_or_default();
        (c.text, c.spans, c.version) = (display.into(), spans, c.version.wrapping_add(1));
        self.texts.set(target, c);
        self.tree.mark_dirty(
            target,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        if let Ok(r) = self.tree.rare_mut(target) {
            r.a11y_value = Some(a11y_val);
        }
    }

    pub fn focused_editor_ime_snapshot(&self) -> Option<EditorImeSnapshot> {
        let focused = self.interaction.focus.focused()?;
        let ed = self.editors.get(&focused)?;
        let target = ed.target_text_node.unwrap_or(focused);
        let field_rect = self.node_screen_rect(target);
        let cl = self.editor_layouts.get(&focused).map_or_else(
            || LogicalRect::new(px(0.0), px(0.0), px(1.5), px(16.0)),
            |l| ed.caret_rect(l),
        );
        let ((ex, ey), min_x) = (self.editor_origin(focused, target), field_rect.origin.x);
        let max_x = px(min_x.0 + field_rect.size.width.0.max(0.0));
        let caret_rect = LogicalRect::new(
            px(min_x.0 + ex + cl.origin.x.0).clamp(min_x, max_x),
            px(field_rect.origin.y.0 + ey + cl.origin.y.0),
            cl.size.width,
            cl.size.height,
        );
        Some(EditorImeSnapshot {
            editor_id: focused.to_bits(),
            text: if ed.is_masked() {
                ed.display_text()
            } else {
                ed.text()
            },
            caret_rect,
        })
    }

    pub fn resize(&mut self, viewport: LogicalSize, scale: ScaleFactor) {
        if self.viewport != viewport || self.scale != scale {
            (self.viewport, self.scale) = (viewport, scale);
            let root = self.tree.root();
            self.tree.dirty.full_paint = true;
            self.tree
                .mark_dirty(root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
            self.mark_scene_dirty();
        }
    }

    pub fn flush_layout(&mut self, shaper: &mut TextShaper) -> bool {
        shaper.set_locale(self.locale.as_deref());
        if !self.tree.dirty.style_cascade.is_empty() {
            resolve_dirty_subtrees(&mut self.tree);
            self.reconcile_interactive_states();
        } else if self.reconcile_dirty {
            self.reconcile_interactive_states();
        }
        if !self.tree.dirty.layout_dirty && self.has_ever_painted {
            return false;
        }
        let (texts, images) = (&self.texts, &self.images);
        let _ = self.layout.compute(
            &mut self.tree,
            &mut self.scroll,
            self.viewport,
            self.scale,
            |tree, node, kind, known, avail| {
                measure_leaf(tree, texts, images, shaper, node, kind, known, avail)
            },
        );
        self.flush_scroll_observers();
        self.flush_layout_observers();
        if self.tree.dirty.layout_dirty {
            let (texts, images) = (&self.texts, &self.images);
            let _ = self.layout.compute(
                &mut self.tree,
                &mut self.scroll,
                self.viewport,
                self.scale,
                |tree, node, kind, known, avail| {
                    measure_leaf(tree, texts, images, shaper, node, kind, known, avail)
                },
            );
        }
        self.apply_popups();
        self.position_tooltip();
        self.tree.dirty.full_paint = true;
        self.mark_scene_dirty();
        true
    }

    fn purge_removed(&mut self, nodes: &[NodeId], pred: impl Fn(NodeId) -> bool) {
        self.interaction.clear_matching(&pred, nodes);
        if !self.interaction.popups.is_empty() {
            self.interaction.popups.remove_matching(&pred);
        }
        self.hitboxes.remove_matching(&pred);
        self.deferred_removals.retain(|&(dn, _)| !pred(dn));
    }

    pub fn remove_node(&mut self, node: NodeId) {
        if node == self.portal_root {
            self.clear_children(self.portal_root);
            return;
        }
        if node == self.tree.root() || !self.tree.is_alive(node) {
            return;
        }
        let dpr = self.scale.value().max(1.0);
        let removed_rect = self.node_screen_phys_rect(node, dpr);
        self.tree.dirty.removed_rects.push(removed_rect);
        let owned = if self.interaction.popups.is_empty() {
            Vec::new()
        } else {
            self.interaction
                .popups
                .take_owned_in_subtree(&self.tree, node)
        };
        let has_sc_obs = !self.scroll_observers.is_empty();
        let has_lay_obs = !self.layout_observers.is_empty();
        let nodes = self.tree.remove_subtree(node).expect("live non-root");
        let stale_tip = if nodes.len() <= 16 {
            let tip = self.tooltip.on_nodes_removed(&|n| nodes.contains(&n));
            self.purge_removed(&nodes, |n| nodes.contains(&n));
            tip
        } else {
            let set: AHashSet<NodeId> = nodes.iter().copied().collect();
            let tip = self.tooltip.on_nodes_removed(&|n| set.contains(&n));
            self.purge_removed(&nodes, |n| set.contains(&n));
            tip
        };
        let (has_ed, has_st, has_sc) = (
            !self.editors.is_empty(),
            !self.state_styles.is_empty(),
            !self.node_scopes.is_empty(),
        );
        for n in nodes {
            self.timeline.cancel_node(n);
            self.motion.remove_node(n);
            self.layout.remove_node(n);
            self.texts.remove(n);
            self.charts.remove(n);
            self.images.remove(&n);
            self.scroll.remove_node(n);
            if has_sc_obs {
                self.scroll_observers.remove(&n);
            }
            if has_lay_obs {
                self.layout_observers.remove(&n);
                self.layout_observer_last.remove(&n);
            }
            if has_ed {
                self.editors.remove(&n);
                self.editor_layouts.remove(&n);
            }
            if has_st {
                self.state_styles.remove(&n);
                self.applied_states.remove(&n);
            }
            if has_sc && let Some(sc) = self.node_scopes.remove(&n) {
                self.pending_disposed_scopes.push(sc);
            }
        }
        for (_, root) in owned {
            self.remove_node(root);
        }
        if let Some(tip_root) = stale_tip
            && self.tree.is_alive(tip_root)
        {
            self.remove_node(tip_root);
        }
        self.reconcile_dirty = true;
        self.pacer.request_redraw();
    }

    pub fn handle_input(&mut self, input: &InputKind) -> DispatchOutcome {
        let (mut ed_handled, mut ed_emit, ts) =
            (false, None, (self.timeline.now_s() * 1000.0) as u64);
        if let InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            text,
            ..
        } = input
            && let Some(f) = self.interaction.focus.focused()
            && self.editors.contains_key(&f)
        {
            let lay = self.editor_layouts.get(&f).cloned();
            let (handled, mutated) = self.editors.get_mut(&f).map_or((false, false), |e| {
                e.handle_key_event(
                    *code,
                    *modifiers,
                    text.as_deref(),
                    lay.as_deref(),
                    self.clipboard.as_mut(),
                    ts,
                )
            });
            if handled {
                if mutated {
                    self.sync_editor_visuals(f);
                    ed_emit = self.editors.get(&f).map(|e| (f, e.text()));
                }
                self.touch_caret();
                ed_handled = true;
            }
        }
        if let Some((n, next)) = ed_emit {
            self.interaction.emit_editor_change(n, &next);
        }
        let mut out = dispatch_window_input(self, input);
        if let Some(f) = self.interaction.focus.focused()
            && self.editors.contains_key(&f)
        {
            match input {
                InputKind::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    modifiers,
                } if out
                    .target
                    .is_some_and(|t| self.tree.is_same_or_ancestor(f, t)) =>
                {
                    self.capture_pointer(f);
                    self.apply_editor_hit(
                        f,
                        *position,
                        modifiers.contains(Modifiers::SHIFT),
                        self.interaction.click_count,
                    );
                }
                InputKind::PointerMove { position, .. }
                    if self
                        .interaction
                        .pressed_node
                        .is_some_and(|p| self.tree.is_same_or_ancestor(f, p)) =>
                {
                    self.apply_editor_hit(f, *position, true, 1);
                }
                InputKind::Ime(ime) => {
                    let prev = self.editors.get(&f).map(TextEditor::text);
                    if self
                        .editors
                        .get_mut(&f)
                        .is_some_and(|e| e.handle_ime(ime.clone(), ts))
                    {
                        let changed = self.editors.get(&f).map(TextEditor::text) != prev;
                        self.finish_editor_edit(f, changed);
                    }
                }
                _ => {}
            }
        }
        if out.scroll_changed {
            self.tree
                .mark_dirty(out.target.expect("scroll target"), DirtyFlags::A11Y);
            self.tree.dirty.a11y_full = true;
        }
        out.handled |= ed_handled;
        if out.focus_changed {
            self.caret_reset_s = self.timeline.now_s();
            if let Some(ed) = self
                .interaction
                .focus
                .focused()
                .and_then(|f| self.editors.get_mut(&f))
            {
                ed.scroll_pending = true;
            }
        }
        if out.scroll_changed || out.focus_changed {
            self.tree.dirty.full_paint = true;
            self.mark_scene_dirty();
        } else if out.hovered_changed || out.handled {
            self.pacer.request_redraw();
        }
        self.reconcile_dirty = true;
        self.reconcile_interactive_states();
        if matches!(
            input,
            InputKind::PointerDown { .. }
                | InputKind::Scroll { .. }
                | InputKind::Key {
                    state: KeyState::Down,
                    ..
                }
                | InputKind::PointerLeave
                | InputKind::PointerCancel
                | InputKind::WindowFocusChanged { focused: false }
        ) {
            dismiss_tooltip(self, false);
        } else if matches!(
            input,
            InputKind::PointerMove { .. }
                | InputKind::PointerEnter { .. }
                | InputKind::PointerUp { .. }
        ) {
            sync_tooltip_after_hover(self);
        }
        out
    }

    fn apply_editor_hit(&mut self, node: NodeId, pt: LogicalPoint, extend: bool, clicks: u8) {
        let (Some(lay), Some(loc)) = (
            self.editor_layouts.get(&node).cloned(),
            self.world_to_editor(node, pt),
        ) else {
            return;
        };
        let ed = self.editors.get_mut(&node).expect("editor exists");
        match clicks {
            2 => ed.select_word_at(loc, &lay),
            c if c >= 3 => ed.select_all(),
            _ => ed.pointer_hit(loc, extend, &lay),
        }
        self.touch_caret();
    }

    fn ancestor_scroll(&self, node: NodeId) -> (f32, f32) {
        std::iter::successors(self.tree.parent(node), |&n| self.tree.parent(n))
            .take(4096)
            .filter_map(|anc| self.scroll.get(anc))
            .fold((0.0f32, 0.0f32), |(x, y), s| {
                (x + s.offset.x.0, y + s.offset.y.0)
            })
    }

    fn editor_origin(&self, ed_id: NodeId, tn: NodeId) -> (f32, f32) {
        let ed = self.editors.get(&ed_id).expect("editor exists");
        let bh = self
            .tree
            .geometry(tn)
            .map_or(0.0, |g| g.local_rect.size.height.0);
        let dlh = self
            .texts
            .get(tn)
            .and_then(|c| c.style_override.as_ref())
            .map_or(16.8, |s| {
                (s.font_size.0 * s.line_height).max(s.font_size.0 + 2.0)
            });
        let ch = self
            .editor_layouts
            .get(&ed_id)
            .and_then(|l| l.lines.first())
            .map_or(dlh, |l| (l.bottom - l.top).max(1.0));
        (-ed.scroll_offset.x.0, ((bh - ch) * 0.5).max(0.0))
    }

    fn world_to_editor(&self, ed_id: NodeId, pt: LogicalPoint) -> Option<LogicalPoint> {
        let tn = self
            .editors
            .get(&ed_id)
            .and_then(|e| e.target_text_node)
            .unwrap_or(ed_id);
        let g = self.tree.geometry(tn)?;
        let ((sx, sy), (ex, ey)) = (self.ancestor_scroll(tn), self.editor_origin(ed_id, tn));
        Some(LogicalPoint::new(
            px(pt.x.0 - (g.world_rect.origin.x.0 - sx) - ex),
            px(pt.y.0 - (g.world_rect.origin.y.0 - sy) - ey),
        ))
    }

    pub fn reconcile_interactive_states(&mut self) {
        self.reconcile_dirty = false;
        if self.state_styles.is_empty() {
            return;
        }
        let (fn_, fv, pn, cn) = (
            self.interaction.focus.focused(),
            self.interaction.focus.focus_visible(),
            self.interaction.pressed_node,
            self.interaction.pointer_capture,
        );
        let mut chg = Vec::new();
        for (&node, style) in &self.state_styles {
            let src = style
                .state_source
                .filter(|&s| self.tree.is_alive(s))
                .unwrap_or(node);
            let en = self.tree.inherited_style(src).is_none_or(|s| s.enabled);
            let focused = en
                && fn_.is_some_and(|f| {
                    f == src || (style.match_focus_within && self.tree.is_ancestor(src, f))
                });
            let hovered = en && self.interaction.is_hovered(src);
            let pressed = en
                && pn.is_some_and(|p| self.tree.is_same_or_ancestor(src, p))
                && (hovered || cn == Some(src));
            let next = (u8::from(pressed) * SK_PRESSED)
                | (u8::from(hovered) * SK_HOVERED)
                | (u8::from(focused) * SK_FOCUSED)
                | (u8::from(focused && fv) * SK_FOCUS_VIS);
            let prev = self.applied_states.get(&node).copied().unwrap_or(0);
            if prev != next {
                chg.push((node, prev, next));
            }
        }
        for (node, prev, next) in chg {
            self.applied_states.insert(node, next);
            let style = self
                .state_styles
                .get(&node)
                .expect("retained state style")
                .clone();
            let (pt, tgt) = (resolve_target(&style, prev), resolve_target(&style, next));
            let dur = if (prev ^ next) & SK_PRESSED != 0 {
                style.press_duration_s
            } else {
                style.hover_duration_s
            };
            let vis = self.tree.visual_style(node);
            let rbg = style
                .rest
                .fill
                .or_else(|| vis.map(|v| v.background))
                .unwrap_or(Color::TRANSPARENT);
            let rbd = style
                .rest
                .border_color
                .or_else(|| vis.map(|v| v.border.color))
                .unwrap_or(Color::TRANSPARENT);
            let cur = self.timeline.node_motion(node);
            let curve = TransitionCurve::Timed {
                duration_s: dur,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            };
            for (en, prop, f, t) in [
                (
                    style.animates_fill(),
                    PropertyKind::Fill,
                    cur.fill.unwrap_or(rbg),
                    tgt.fill.unwrap_or(rbg),
                ),
                (
                    style.animates_border(),
                    PropertyKind::BorderColor,
                    cur.border_color.unwrap_or(rbd),
                    tgt.border_color.unwrap_or(rbd),
                ),
            ] {
                if en {
                    self.timeline.start_color(
                        Some(node),
                        prop,
                        f,
                        t,
                        dur,
                        Easing::EaseOut,
                        RepeatMode::Once,
                        0.0,
                    );
                }
            }
            let any_p =
                |f: fn(StateStyleTarget) -> Option<f32>| style.targets().any(|t| f(t).is_some());
            let sc = any_p(|t| t.scale) && tgt.scale.unwrap_or(1.0) != pt.scale.unwrap_or(1.0);
            for (en, prop, f, t) in [
                (
                    sc,
                    PropertyKind::ScaleX,
                    cur.scale.x,
                    tgt.scale.unwrap_or(1.0),
                ),
                (
                    sc,
                    PropertyKind::ScaleY,
                    cur.scale.y,
                    tgt.scale.unwrap_or(1.0),
                ),
                (
                    any_p(|t| t.translate_y),
                    PropertyKind::TranslateY,
                    cur.translate.y,
                    tgt.translate_y.unwrap_or(0.0),
                ),
                (
                    any_p(|t| t.opacity),
                    PropertyKind::Opacity,
                    cur.opacity.unwrap_or(1.0),
                    tgt.opacity.unwrap_or(1.0),
                ),
            ] {
                if en {
                    self.timeline
                        .start_scalar(Some(node), prop, f, t, curve, 0.0);
                }
            }
            if ((prev ^ next) & SK_FOCUS_VIS != 0 && style.focus_ring.is_some())
                || pt.shadow != tgt.shadow
                || !self.motion.has_slot(node)
            {
                self.tree.mark_dirty(node, DirtyFlags::PAINT);
            }
            self.pacer.request_redraw();
        }
    }

    pub fn text_byte_index_at(
        &self,
        node: NodeId,
        pt: LogicalPoint,
        shaper: &mut TextShaper,
    ) -> Option<usize> {
        shaper.set_locale(self.locale.as_deref());
        let c = self.texts.get(node)?;
        let g = self.tree.geometry(node).expect("live text geometry");
        let style = Self::text_style_for(&self.tree, c.style_override.as_ref(), node);
        let mw = (g.world_rect.size.width.0 > 0.0).then_some(g.world_rect.size.width.0);
        let sh = shaper.shape(&c.text, &c.spans, &style, mw);
        Some(
            sh.hit_test(LogicalPoint::new(
                px(pt.x.0 - g.world_rect.origin.x.0),
                px(pt.y.0 - g.world_rect.origin.y.0),
            ))
            .0,
        )
    }

    fn is_paintable(&self, node: NodeId) -> bool {
        std::iter::successors(Some(node), |&n| self.tree.parent(n)).all(|id| {
            self.tree.is_alive(id)
                && self
                    .tree
                    .layout_style(id)
                    .is_some_and(|ls| ls.taffy.display != Display::None)
                && !self.tree.geometry(id).is_some_and(|g| g.overflow_hidden)
                && self.tree.visual_style(id).is_none_or(|v| v.opacity > 0.0)
        })
    }

    fn node_screen_phys_rect(&self, node: NodeId, dpr: f32) -> [f32; 4] {
        let Some(g) = self.tree.geometry(node) else {
            return [0.0; 4];
        };
        let shadow_ext = |s: ShadowStyle| {
            s.blur.0.max(0.0) * 2.5 + s.spread.0.abs() + s.offset.x.0.abs().max(s.offset.y.0.abs())
        };
        let (sx, sy) = self.ancestor_scroll(node);
        let vis_pad = self.tree.visual_style(node).map_or(0.0, |v| {
            let sh = v.shadow.map_or(0.0, shadow_ext);
            let fr = v
                .focus_ring
                .map_or(0.0, |r| r.offset.0.max(0.0) + r.width.0.max(0.0));
            sh.max(fr) * dpr
        });
        let state_pad = self.state_styles.get(&node).map_or(0.0, |s| {
            let fr = s
                .focus_ring
                .map_or(0.0, |r| (r.offset.0.max(0.0) + r.width.0.max(0.0)) * dpr);
            let sh = s
                .targets()
                .filter_map(|t| t.shadow)
                .map(shadow_ext)
                .fold(0.0f32, f32::max)
                * dpr;
            fr.max(sh)
        });
        let pad = vis_pad.max(state_pad) + 2.0 * dpr;
        [
            g.physical_rect[0] - (sx * dpr).round() - pad,
            g.physical_rect[1] - (sy * dpr).round() - pad,
            g.physical_rect[2] + pad * 2.0,
            g.physical_rect[3] + pad * 2.0,
        ]
    }

    fn node_needs_layer_slot(&self, node: NodeId) -> bool {
        let vis = self
            .tree
            .visual_style(node)
            .expect("paintable node visual style");
        if vis.backdrop_blur.0 > 0.0 || self.tree.child_count(node) == 0 {
            return false;
        }
        let snap = self.timeline.node_motion(node);
        vis.opacity.clamp(0.0, 1.0) < 0.999
            || snap.opacity.is_some_and(|o| o < 0.999)
            || self.timeline.node_has_active_opacity(node)
    }

    pub fn needs_work(&self) -> bool {
        self.scene_dirty
            || self.motion_dirty
            || self.motion_present_pending
            || self.backdrop_dirty
            || !self.has_ever_painted
            || self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty()
            || self.timeline.has_active_matching(|n| self.is_paintable(n))
            || !self.deferred_removals.is_empty()
            || self.pacer.redraw_requested
    }

    pub fn step_frame(
        &mut self,
        now_s: f64,
        _: f64,
        shaper: &mut TextShaper,
        atlas: &mut GlyphAtlas,
        renderer: &mut dyn RendererBackend,
    ) -> Result<FrameOutcome, RenderError> {
        self.interaction.set_clock(now_s);
        self.timeline.sync_clock(now_s);
        if self.reconcile_dirty || !self.tree.dirty.style_cascade.is_empty() {
            self.reconcile_interactive_states();
        }
        tick_tooltip(self, now_s);
        let anim = self.timeline.advance(now_s);
        let mut rm = Vec::new();
        self.deferred_removals.retain(|&(n, h)| {
            if self.timeline.reduce_motion() || self.timeline.is_finished(h) {
                rm.push(n);
                false
            } else {
                true
            }
        });
        rm.into_iter().for_each(|n| self.remove_node(n));
        let f_ed_node = self
            .interaction
            .focus
            .focused()
            .filter(|f| self.editors.contains_key(f));
        let f_ed = f_ed_node.is_some();
        let caret_vis = !f_ed
            || self.timeline.reduce_motion()
            || (((now_s - self.caret_reset_s).max(0.0) / 0.53) as u64).is_multiple_of(2);
        if let Some(en) = f_ed_node
            && caret_vis != self.last_caret_visible
        {
            self.last_caret_visible = caret_vis;
            self.tree.mark_dirty(en, DirtyFlags::PAINT);
        }
        let motion_pending = anim > 0 || self.motion_dirty || self.motion_present_pending;
        if motion_pending
            && self.timeline.any_animated_node(|n| {
                if !self.is_paintable(n) {
                    return false;
                }
                if !self.motion.has_slot(n) {
                    return true;
                }
                if self.timeline.node_has_affine_track(n)
                    && !self.motion.is_affine_animated(self.motion.slot_of(n))
                {
                    return true;
                }
                self.node_needs_layer_slot(n) && !self.motion.is_layer_slot(n)
            })
        {
            self.scene_dirty = true;
        }
        let structural = self.scene_dirty
            || !self.has_ever_painted
            || self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty();
        let bd_dirty = self.backdrop_dirty;
        if !structural && !motion_pending && !bd_dirty {
            self.pacer.redraw_requested = false;
            return Ok(FrameOutcome {
                frame_index: self.frame_index,
                idle: true,
                ..Default::default()
            });
        }
        let vp = self.viewport_px();
        self.frame_index += 1;
        atlas.begin_frame(self.frame_index, renderer.completed_fence());
        if !structural {
            let retry_motion = self.motion_present_pending;
            let refresh = if motion_pending {
                self.motion.refresh_from_timeline_damage(&self.timeline)
            } else {
                MotionRefresh::default()
            };
            self.backdrop_dirty = false;
            self.motion_dirty = false;
            self.motion_present_pending = false;
            if !refresh.changed && !retry_motion && !bd_dirty {
                self.pacer.redraw_requested = false;
                return Ok(FrameOutcome {
                    frame_index: self.frame_index,
                    idle: true,
                    ..Default::default()
                });
            }
            let dpr = self.scale.value().max(1.0);
            if refresh.affine_changed || refresh.hitbox_changed {
                self.hitboxes.sync_motion(&self.motion, dpr);
            }
            if bd_dirty {
                self.display_list.ambient_backdrop = self
                    .canvas_backdrop
                    .map(|b| ambient_backdrop_from_style(b, dpr));
            }
            let damage_state = if bd_dirty || retry_motion {
                DamageState::Full
            } else {
                clamp_damage(refresh.damage, vp)
            };
            let damage_rect = damage_rect_for(damage_state, vp);
            let render_dmg = if bd_dirty || retry_motion {
                RenderDamage::Full
            } else {
                quantize_damage_px(damage_state, vp)
            };
            renderer.set_frame_damage(render_dmg);
            let stats = renderer.render_motion_only(&self.display_list, &self.motion, atlas);
            renderer.set_frame_damage(RenderDamage::Full);
            let stats = stats?;
            self.last_render_stats = stats;
            if stats.skipped {
                self.backdrop_dirty = bd_dirty;
                self.motion_present_pending = refresh.changed || retry_motion;
                self.tree.dirty.full_paint = true;
                self.pacer.request_redraw();
                return Ok(FrameOutcome {
                    frame_index: self.frame_index,
                    render_stats: stats,
                    ..Default::default()
                });
            }
            self.tree.dirty.full_paint = false;
            self.pacer
                .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
            if (refresh.affine_changed || refresh.hitbox_changed) && sync_hover_from_hitboxes(self)
            {
                self.reconcile_interactive_states();
                sync_tooltip_after_hover(self);
                self.pacer.request_redraw();
            }
            return Ok(FrameOutcome {
                frame_index: self.frame_index,
                did_render: true,
                motion_only_update: true,
                damage_rect,
                render_stats: stats,
                ..Default::default()
            });
        }
        let dpr = self.scale.value().max(1.0);
        let full_damage = !self.has_ever_painted
            || self.tree.dirty.full_paint
            || self.motion_present_pending
            || bd_dirty
            || (self.scene_dirty
                && self.tree.dirty.paint_nodes.is_empty()
                && self.tree.dirty.removed_rects.is_empty()
                && self.tree.dirty.layout_roots.is_empty());
        let mut tracked_dirty = Vec::new();
        let mut damage: Option<[f32; 4]> = None;
        if !full_damage {
            for &r in &self.tree.dirty.removed_rects {
                damage = union_phys_rect(damage, r);
            }
            tracked_dirty.extend_from_slice(&self.tree.dirty.paint_nodes);
            tracked_dirty.extend_from_slice(&self.tree.dirty.layout_roots);
            for &n in &tracked_dirty {
                damage = union_phys_rect(damage, self.node_screen_phys_rect(n, dpr));
            }
        }
        let (did_cascade, did_layout, layout_report) = self.run_layout_phase(shaper);
        if !full_damage {
            for &n in &tracked_dirty {
                if self.tree.is_alive(n) {
                    damage = union_phys_rect(damage, self.node_screen_phys_rect(n, dpr));
                }
            }
            for &n in &self.tree.dirty.paint_nodes {
                if self.tree.is_alive(n) {
                    damage = union_phys_rect(damage, self.node_screen_phys_rect(n, dpr));
                }
            }
        }
        let frame_damage_state = if full_damage {
            DamageState::Full
        } else {
            clamp_damage(damage, vp)
        };
        let frame_damage = damage_rect_for(frame_damage_state, vp);
        self.run_paint_phase(shaper, atlas, caret_vis, renderer.completed_fence());
        let render_dmg = if full_damage || did_layout || did_cascade || motion_pending {
            RenderDamage::Full
        } else {
            quantize_damage_px(frame_damage_state, vp)
        };
        renderer.set_frame_damage(render_dmg);
        let stats = if self.has_ever_painted {
            renderer.render_frame(&self.display_list, &self.motion, atlas)
        } else {
            renderer.render_first_frame(&self.display_list, &self.motion, atlas)
        };
        renderer.set_frame_damage(RenderDamage::Full);
        let stats = stats?;
        Ok(self.finish_structural_render(
            now_s,
            did_cascade,
            did_layout,
            layout_report,
            frame_damage,
            stats,
        ))
    }

    fn run_layout_phase(&mut self, shaper: &mut TextShaper) -> (bool, bool, LayoutReport) {
        shaper.set_locale(self.locale.as_deref());
        let did_cascade = !self.tree.dirty.style_cascade.is_empty();
        if did_cascade {
            resolve_dirty_subtrees(&mut self.tree);
            self.reconcile_interactive_states();
        }
        let did_layout = self.tree.dirty.layout_dirty || !self.has_ever_painted;
        let mut layout_report = if did_layout {
            let (texts, images) = (&self.texts, &self.images);
            self.layout.compute(
                &mut self.tree,
                &mut self.scroll,
                self.viewport,
                self.scale,
                |tree, node, kind, known, avail| {
                    measure_leaf(tree, texts, images, shaper, node, kind, known, avail)
                },
            )
        } else {
            LayoutReport::default()
        };
        self.flush_scroll_observers();
        self.flush_layout_observers();
        if self.tree.dirty.layout_dirty {
            let (texts, images) = (&self.texts, &self.images);
            let extra = self.layout.compute(
                &mut self.tree,
                &mut self.scroll,
                self.viewport,
                self.scale,
                |tree, node, kind, known, avail| {
                    measure_leaf(tree, texts, images, shaper, node, kind, known, avail)
                },
            );
            layout_report.roots_computed += extra.roots_computed;
            layout_report.nodes_snapped += extra.nodes_snapped;
            layout_report.cache_hits += extra.cache_hits;
            layout_report.cache_misses += extra.cache_misses;
        }
        self.apply_popups();
        self.position_tooltip();
        (did_cascade, did_layout, layout_report)
    }

    fn run_paint_phase(
        &mut self,
        shaper: &mut TextShaper,
        atlas: &mut GlyphAtlas,
        caret_vis: bool,
        completed_fence: u64,
    ) {
        shaper.set_locale(self.locale.as_deref());
        self.text_to_editor.clear();
        for (&id, ed) in &self.editors {
            self.text_to_editor
                .insert(ed.target_text_node.unwrap_or(id), id);
        }
        paint_scene(self, shaper, atlas, caret_vis, completed_fence);
        self.motion
            .sync_bounds_from_display_list(&self.display_list);
    }

    fn finish_structural_render(
        &mut self,
        now_s: f64,
        did_cascade: bool,
        did_layout: bool,
        layout_report: LayoutReport,
        frame_damage: Option<[f32; 4]>,
        stats: RenderStats,
    ) -> FrameOutcome {
        self.last_render_stats = stats;
        if stats.skipped {
            self.scene_dirty = true;
            self.tree.dirty.full_paint = true;
            self.pacer.request_redraw();
            return FrameOutcome {
                frame_index: self.frame_index,
                did_cascade,
                did_layout,
                did_paint: true,
                did_render: false,
                motion_only_update: false,
                idle: false,
                damage_rect: frame_damage,
                layout_report,
                render_stats: stats,
            };
        }
        self.pacer
            .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
        self.tree.clear_all_dirty_queues();
        (
            self.scene_dirty,
            self.motion_dirty,
            self.motion_present_pending,
            self.backdrop_dirty,
            self.has_ever_painted,
        ) = (false, false, false, false, true);
        if sync_hover_from_hitboxes(self) {
            self.reconcile_interactive_states();
            sync_tooltip_after_hover(self);
            self.pacer.request_redraw();
        }
        FrameOutcome {
            frame_index: self.frame_index,
            did_cascade,
            did_layout,
            did_paint: true,
            did_render: true,
            motion_only_update: false,
            idle: false,
            damage_rect: frame_damage,
            layout_report,
            render_stats: stats,
        }
    }

    pub(crate) fn prepare_first_frame(
        &mut self,
        now_s: f64,
        shaper: &mut TextShaper,
        atlas: &mut GlyphAtlas,
    ) -> PreparedFirstFrame {
        self.set_clock(now_s);
        let vp = self.viewport_px();
        self.frame_index += 1;
        atlas.begin_frame(self.frame_index, 0);
        let (did_cascade, did_layout, layout_report) = self.run_layout_phase(shaper);
        self.run_paint_phase(shaper, atlas, true, 0);
        self.tree.clear_all_dirty_queues();
        (
            self.scene_dirty,
            self.motion_dirty,
            self.motion_present_pending,
            self.backdrop_dirty,
        ) = (false, false, false, false);
        PreparedFirstFrame {
            did_cascade,
            did_layout,
            layout_report,
            vp,
        }
    }

    pub(crate) fn has_pending_structural_or_motion(&self) -> bool {
        self.scene_dirty
            || self.motion_dirty
            || self.backdrop_dirty
            || self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty()
    }

    pub(crate) fn submit_prepared_first_frame(
        &mut self,
        now_s: f64,
        prep: PreparedFirstFrame,
        atlas: &mut GlyphAtlas,
        renderer: &mut dyn RendererBackend,
    ) -> Result<FrameOutcome, RenderError> {
        let frame_damage = damage_rect_for(DamageState::Full, prep.vp);
        renderer.set_frame_damage(RenderDamage::Full);
        let stats = renderer.render_first_frame(&self.display_list, &self.motion, atlas);
        renderer.set_frame_damage(RenderDamage::Full);
        let stats = stats?;
        Ok(self.finish_structural_render(
            now_s,
            prep.did_cascade,
            prep.did_layout,
            prep.layout_report,
            frame_damage,
            stats,
        ))
    }

    pub(crate) fn apply_popups(&mut self) {
        let ups: Vec<_> = self
            .interaction
            .popups
            .entries()
            .iter()
            .filter_map(|p| {
                let mut pl = p.placement?;
                if let Some(anchor_node) = p.anchor_node
                    && self.tree.is_alive(anchor_node)
                {
                    pl.anchor = self.node_screen_rect(anchor_node);
                }
                let sz = self
                    .tree
                    .geometry(p.root)
                    .expect("live popup root")
                    .local_rect
                    .size;
                Some((p.root, pl.compute_origin(sz, self.viewport)))
            })
            .collect();
        let updated = !ups.is_empty();
        for (node, origin) in ups {
            self.shift_positioned_subtree(node, origin);
        }
        if updated {
            self.flush_layout_observers();
        }
    }

    fn position_tooltip(&mut self) {
        let Some((anchor, root)) = self.tooltip.active() else {
            return;
        };
        if !self.is_paintable(anchor) {
            dismiss_tooltip(self, false);
            return;
        }
        let tip_geom = self.tree.geometry(root).expect("tooltip root geometry");
        let anchor_rect = self.node_screen_rect(anchor);
        let origin = self
            .tooltip
            .placement_for(anchor_rect)
            .compute_origin(tip_geom.local_rect.size, self.viewport);
        self.shift_positioned_subtree(root, origin);
    }
}

pub(crate) fn measure_leaf(
    tree: &DomTree,
    texts: &TextStore,
    images: &AHashMap<NodeId, ImageContent>,
    shaper: &mut TextShaper,
    node: NodeId,
    kind: NodeKind,
    known: taffy::Size<Option<f32>>,
    avail: taffy::Size<AvailableSpace>,
) -> LogicalSize {
    match kind {
        NodeKind::Text(_) => {
            let Some(c) = texts.get(node) else {
                return LogicalSize::ZERO;
            };
            let st = Window::text_style_for(tree, c.style_override.as_ref(), node);
            let mw = known.width.or(match avail.width {
                AvailableSpace::Definite(w) => Some(w),
                AvailableSpace::MinContent => Some(0.0),
                AvailableSpace::MaxContent => None,
            });
            let sh = shaper.shape(&c.text, &c.spans, &st, mw);
            LogicalSize::new(
                px(known.width.unwrap_or(sh.width)),
                px(known.height.unwrap_or(sh.height)),
            )
        }
        NodeKind::Image(_) => {
            let (iw, ih) = images.get(&node).map_or((0.0, 0.0), |c| {
                (c.image.width as f32, c.image.height as f32)
            });
            let (w, h) = match (known.width, known.height) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, if iw > 0.0 { w * ih / iw } else { 0.0 }),
                (None, Some(h)) => (if ih > 0.0 { h * iw / ih } else { 0.0 }, h),
                (None, None) => (iw, ih),
            };
            LogicalSize::new(px(w), px(h))
        }
        _ => LogicalSize::new(
            px(known.width.unwrap_or(0.0)),
            px(known.height.unwrap_or(0.0)),
        ),
    }
}

fn shift_geom(g: &mut LayoutGeometry, dx: f32, dy: f32, dpr: f32) {
    (g.physical_rect[0], g.physical_rect[1]) = (g.physical_rect[0] + dx, g.physical_rect[1] + dy);
    let (ix, iy) = (dx.round() as i32, dy.round() as i32);
    g.device_rect = [
        g.device_rect[0].saturating_add(ix),
        g.device_rect[1].saturating_add(iy),
        g.device_rect[2].saturating_add(ix),
        g.device_rect[3].saturating_add(iy),
    ];
    g.world_rect.origin =
        LogicalPoint::new(px(g.physical_rect[0] / dpr), px(g.physical_rect[1] / dpr));
}

fn resolve_target(style: &NodeStateStyle, key: u8) -> StateStyleTarget {
    let mut t = style.rest;
    for (bit, l) in [
        (SK_HOVERED, style.hover),
        (SK_FOCUSED, style.focused),
        (SK_PRESSED, style.pressed),
    ] {
        if key & bit != 0
            && let Some(l) = l
        {
            t = t.overlay(l);
        }
    }
    t
}

#[derive(Default)]
pub struct App {
    reactive: ReactiveRuntime,
    shaper: TextShaper,
    atlas: GlyphAtlas,
    resources: ResourceManager,
    windows: GenSlab<Window>,
}

impl App {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn reactive(&self) -> &ReactiveRuntime {
        &self.reactive
    }
    pub fn reactive_mut(&mut self) -> &mut ReactiveRuntime {
        &mut self.reactive
    }
    pub fn resources(&self) -> &ResourceManager {
        &self.resources
    }
    pub fn resources_mut(&mut self) -> &mut ResourceManager {
        &mut self.resources
    }
    pub fn create_window(
        &mut self,
        title: impl Into<String>,
        vp: LogicalSize,
        scale: ScaleFactor,
    ) -> WindowId {
        let (i, g) = self
            .windows
            .insert_with(|i, g| Window::new(WindowId::new(i, g), title, vp, scale));
        WindowId::new(i, g)
    }
    pub fn close_window(&mut self, id: WindowId) -> bool {
        self.windows.remove(id.index(), id.generation()).is_some()
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(id.index(), id.generation())
    }
    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.get_mut(id.index(), id.generation())
    }
    pub fn window_and_reactive_mut(
        &mut self,
        id: WindowId,
    ) -> Option<(&mut Window, &mut ReactiveRuntime)> {
        Some((
            self.windows.get_mut(id.index(), id.generation())?,
            &mut self.reactive,
        ))
    }
    pub fn flush_reactive(&mut self, id: WindowId) -> usize {
        let Some(w) = self.windows.get_mut(id.index(), id.generation()) else {
            return 0;
        };
        for sc in w.take_disposed_scopes() {
            self.reactive.dispose_scope(sc);
        }
        let ran = self.reactive.flush(w);
        for sc in w.take_disposed_scopes() {
            self.reactive.dispose_scope(sc);
        }
        ran
    }
    pub fn window_needs_work(&self, id: WindowId) -> bool {
        self.reactive.has_pending_work() || self.window(id).is_some_and(Window::needs_work)
    }
    pub fn flush_window_layout(&mut self, id: WindowId) -> bool {
        let _ = self.flush_reactive(id);
        let Some(w) = self.windows.get_mut(id.index(), id.generation()) else {
            return false;
        };
        w.flush_layout(&mut self.shaper)
    }
    pub fn step_window_with(
        &mut self,
        id: WindowId,
        now_s: f64,
        dt_s: f64,
        renderer: &mut dyn RendererBackend,
    ) -> Result<FrameOutcome, RenderError> {
        let _ = self.flush_reactive(id);
        let w = self
            .windows
            .get_mut(id.index(), id.generation())
            .ok_or_else(|| RenderError::Surface("invalid or closed window id".into()))?;
        w.step_frame(now_s, dt_s, &mut self.shaper, &mut self.atlas, renderer)
    }

    pub(crate) fn prepare_first_frame(
        &mut self,
        id: WindowId,
        now_s: f64,
    ) -> Option<PreparedFirstFrame> {
        let _ = self.flush_reactive(id);
        let w = self.windows.get_mut(id.index(), id.generation())?;
        Some(w.prepare_first_frame(now_s, &mut self.shaper, &mut self.atlas))
    }

    pub(crate) fn submit_prepared_first_frame(
        &mut self,
        id: WindowId,
        now_s: f64,
        prep: PreparedFirstFrame,
        renderer: &mut dyn RendererBackend,
    ) -> Result<FrameOutcome, RenderError> {
        let w = self
            .windows
            .get_mut(id.index(), id.generation())
            .ok_or_else(|| RenderError::Surface("invalid or closed window id".into()))?;
        w.submit_prepared_first_frame(now_s, prep, &mut self.atlas, renderer)
    }

    pub(crate) fn window_has_pending_mutation(&mut self, id: WindowId) -> bool {
        let _ = self.flush_reactive(id);
        self.window(id)
            .is_some_and(Window::has_pending_structural_or_motion)
    }
}

fn damage_rect_for(state: DamageState, vp: [u32; 2]) -> Option<[f32; 4]> {
    match state {
        DamageState::Empty => None,
        DamageState::Partial(r) => Some(r),
        DamageState::Full => Some([0.0, 0.0, vp[0] as f32, vp[1] as f32]),
    }
}

pub(crate) fn clamp_damage(rect: Option<[f32; 4]>, vp: [u32; 2]) -> DamageState {
    let Some(r) = rect else {
        return DamageState::Empty;
    };
    let (vw, vh) = (vp[0] as f32, vp[1] as f32);
    let x0 = r[0].clamp(0.0, vw);
    let y0 = r[1].clamp(0.0, vh);
    let x1 = (r[0] + r[2]).clamp(0.0, vw);
    let y1 = (r[1] + r[3]).clamp(0.0, vh);
    if x1 > x0 && y1 > y0 {
        DamageState::Partial([x0, y0, x1 - x0, y1 - y0])
    } else {
        DamageState::Empty
    }
}

pub(crate) fn quantize_damage_px(damage: DamageState, vp: [u32; 2]) -> RenderDamage {
    let r = match damage {
        DamageState::Empty => return RenderDamage::Empty,
        DamageState::Full => return RenderDamage::Full,
        DamageState::Partial(r) => r,
    };
    let (vw, vh) = (vp[0].max(1), vp[1].max(1));
    let x0 = (r[0].floor().max(0.0) as u32).min(vw);
    let y0 = (r[1].floor().max(0.0) as u32).min(vh);
    let x1 = ((r[0] + r[2]).ceil().max(0.0) as u32).min(vw);
    let y1 = ((r[1] + r[3]).ceil().max(0.0) as u32).min(vh);
    if x1 <= x0 || y1 <= y0 {
        RenderDamage::Empty
    } else if x0 == 0 && y0 == 0 && x1 == vw && y1 == vh {
        RenderDamage::Full
    } else {
        RenderDamage::Partial([x0, y0, x1 - x0, y1 - y0])
    }
}
