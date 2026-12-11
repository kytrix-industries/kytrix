use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use smol_str::SmolStr;
use taffy::{AvailableSpace, style::Display};

use crate::{
    a11y::A11yProjector,
    animation::{
        AnimationHandle, AnimationTimeline, Easing, MotionTable, PropertyKind, RepeatMode,
        TransitionCurve, union_phys_rect,
    },
    chart::ChartStore,
    color::{Color, ColorSpace},
    error::RenderError,
    event::{InputKind, KeyState, Modifiers, PointerButton},
    interaction::{
        DispatchOutcome, InteractionEngine, PopupId, dispatch_window_input, emit_focus_diff,
    },
    layout::{LayoutReport, LayoutStore},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::types::{Clipboard, EditorImeSnapshot},
    reactive::{GenSlab, ReactiveRuntime, ScopeId},
    render::types::{RenderStats, RendererBackend},
    resources::{ImageContent, ResourceManager},
    scene::{DisplayList, paint_scene},
    style::{NodeStateStyle, StateStyleTarget, resolve_dirty_subtrees},
    text::{
        atlas::GlyphAtlas,
        edit::TextEditor,
        shaper::{ShapedParagraph, TextShaper, TextStore, TextStyle},
    },
    tree::{
        DirtyFlags, DomTree, FocusPolicy, HitboxList, LayoutGeometry, NodeId, NodeKind,
        ScrollStore, WindowId,
    },
};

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
    pub id: WindowId,
    pub title: String,
    pub tree: DomTree,
    pub layout: LayoutStore,
    pub scroll: ScrollStore,
    pub texts: TextStore,
    pub charts: ChartStore,
    pub images: AHashMap<NodeId, ImageContent>,
    pub editors: AHashMap<NodeId, TextEditor>,
    pub state_styles: AHashMap<NodeId, NodeStateStyle>,
    pub timeline: AnimationTimeline,
    pub motion: MotionTable,
    pub interaction: InteractionEngine,
    pub a11y: A11yProjector,
    pub display_list: DisplayList,
    pub hitboxes: HitboxList,
    pub pacer: FramePacer,
    pub viewport: LogicalSize,
    pub scale: ScaleFactor,
    pub clear_color: Color,
    pub last_render_stats: RenderStats,
    pub frame_index: u64,
    clipboard: Box<dyn Clipboard>,
    applied_states: AHashMap<NodeId, u8>,
    pub editor_layouts: AHashMap<NodeId, Arc<ShapedParagraph>>,
    pub text_to_editor: AHashMap<NodeId, NodeId>,
    deferred_removals: Vec<(NodeId, AnimationHandle)>,
    node_scopes: AHashMap<NodeId, ScopeId>,
    pending_disposed_scopes: Vec<ScopeId>,
    caret_reset_s: f64,
    last_caret_visible: bool,
    scene_dirty: bool,
    has_ever_painted: bool,
    reconcile_dirty: bool,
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
        Self {
            id,
            title,
            tree: DomTree::new(id),
            layout: LayoutStore::default(),
            scroll: ScrollStore::default(),
            texts: TextStore::default(),
            charts: ChartStore::default(),
            images: AHashMap::new(),
            editors: AHashMap::new(),
            state_styles: AHashMap::new(),
            timeline: AnimationTimeline::default(),
            motion: MotionTable::default(),
            interaction: InteractionEngine::default(),
            a11y,
            display_list: DisplayList::default(),
            hitboxes: HitboxList::default(),
            pacer: FramePacer::default(),
            viewport,
            scale,
            clear_color: Color::hex(0x0B0F17),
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
            has_ever_painted: false,
            reconcile_dirty: true,
        }
    }

    pub fn set_clipboard(&mut self, c: Box<dyn Clipboard>) {
        self.clipboard = c;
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
    pub fn set_state_style(&mut self, node: NodeId, style: NodeStateStyle) {
        self.state_styles.insert(node, style);
        self.applied_states.entry(node).or_default();
        self.reconcile_dirty = true;
        self.tree.mark_dirty(node, DirtyFlags::PAINT);
        self.pacer.request_redraw();
    }
    pub fn close_popup(&mut self, id: PopupId) -> Vec<PopupId> {
        self.interaction
            .popups
            .take_closed(id)
            .into_iter()
            .map(|(pid, _, cb)| {
                if let Some(mut f) = cb {
                    f(pid, self);
                }
                pid
            })
            .collect()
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
        self.layout
            .set_node_location_px(node, (loc.x.0 * dpr).round(), (loc.y.0 * dpr).round());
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
            if let Ok(r) = self.tree.rare_mut(n) {
                (
                    r.pointer_transparent,
                    r.focus_policy,
                    r.a11y_role,
                    r.a11y_label,
                    r.a11y_value,
                ) = (true, FocusPolicy::None, None, None, None);
            }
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
        let ((display, spans), raw) = (e.display_text_and_spans(), SmolStr::from(e.text()));
        let mut c = self.texts.get(target).cloned().unwrap_or_default();
        (c.text, c.spans, c.version) = (display.into(), spans, c.version.wrapping_add(1));
        self.texts.set(target, c);
        self.tree
            .mark_dirty(target, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        if let Ok(r) = self.tree.rare_mut(target) {
            r.a11y_value = Some(raw);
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
            text: ed.text(),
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

    fn purge_removed(&mut self, nodes: &[NodeId], pred: impl Fn(NodeId) -> bool) {
        self.interaction.clear_matching(&pred, nodes);
        if !self.interaction.popups.is_empty() {
            self.interaction.popups.remove_matching(&pred);
        }
        self.hitboxes.remove_matching(&pred);
        self.deferred_removals.retain(|&(dn, _)| !pred(dn));
    }

    pub fn remove_node(&mut self, node: NodeId) {
        if !self.tree.is_alive(node) {
            return;
        }
        let dpr = self.scale.value().max(1.0);
        let removed_rect = self.node_screen_phys_rect(node, dpr);
        if removed_rect[2] > 0.0 && removed_rect[3] > 0.0 {
            self.tree.dirty.removed_rects.push(removed_rect);
        }
        let owned = if self.interaction.popups.is_empty() {
            Vec::new()
        } else {
            self.interaction
                .popups
                .take_owned_in_subtree(&self.tree, node)
        };
        if let Ok(nodes) = self.tree.remove_subtree(node) {
            if nodes.len() <= 16 {
                self.purge_removed(&nodes, |n| nodes.contains(&n));
            } else {
                let set: AHashSet<NodeId> = nodes.iter().copied().collect();
                self.purge_removed(&nodes, |n| set.contains(&n));
            }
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
        }
        for (_, root) in owned {
            if self.tree.is_alive(root) {
                self.remove_node(root);
            }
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
        let mut out = dispatch_window_input(self, input);
        if let Some((n, next)) = ed_emit {
            self.interaction.emit_editor_change(n, &next);
        }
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
            self.mark_scene_dirty();
        } else if out.hovered_changed || out.handled {
            self.pacer.request_redraw();
        }
        self.reconcile_dirty = true;
        self.reconcile_interactive_states();
        out
    }

    fn apply_editor_hit(&mut self, node: NodeId, pt: LogicalPoint, extend: bool, clicks: u8) {
        let (Some(lay), Some(loc)) = (
            self.editor_layouts.get(&node).cloned(),
            self.world_to_editor(node, pt),
        ) else {
            return;
        };
        if let Some(ed) = self.editors.get_mut(&node) {
            match clicks {
                2 => ed.select_word_at(loc, &lay),
                c if c >= 3 => ed.select_all(),
                _ => ed.pointer_hit(loc, extend, &lay),
            }
            self.touch_caret();
        }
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
        let Some(ed) = self.editors.get(&ed_id) else {
            return (0.0, 0.0);
        };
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
        self.state_styles.retain(|&node, style| {
            if !self.tree.is_alive(node) {
                self.applied_states.remove(&node);
                return false;
            }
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
            true
        });
        for (node, prev, next) in chg {
            self.applied_states.insert(node, next);
            let Some(style) = self.state_styles.get(&node).cloned() else {
                continue;
            };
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
                .or_else(|| vis.map(|v| v.rim.map_or(v.border.color, |r| r.bottom_hairline)))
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
                        ColorSpace::Oklab,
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
                    any_p(|t| t.rim_boost),
                    PropertyKind::RimBoost,
                    cur.rim_boost.unwrap_or(1.0),
                    tgt.rim_boost.unwrap_or(1.0),
                ),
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
        let (c, g) = (self.texts.get(node)?, self.tree.geometry(node)?);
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
                && self.tree.visual_style(id).is_none_or(|v| v.opacity > 0.0)
        })
    }

    fn node_screen_phys_rect(&self, node: NodeId, dpr: f32) -> [f32; 4] {
        let Some(g) = self.tree.geometry(node) else {
            return [0.0; 4];
        };
        let (sx, sy) = self.ancestor_scroll(node);
        let pad = self
            .tree
            .visual_style(node)
            .map_or(0.0, |v| {
                let sh = v.shadow.map_or(0.0, |s| {
                    s.blur.0.max(0.0) * 2.5
                        + s.spread.0.abs()
                        + s.offset.x.0.abs().max(s.offset.y.0.abs())
                });
                let fr = v
                    .focus_ring
                    .map_or(0.0, |r| r.offset.0.max(0.0) + r.width.0.max(0.0));
                sh.max(fr) * dpr
            })
            .max(
                self.state_styles
                    .get(&node)
                    .and_then(|s| s.focus_ring)
                    .map_or(0.0, |r| (r.offset.0.max(0.0) + r.width.0.max(0.0)) * dpr),
            )
            + 2.0 * dpr;
        [
            g.physical_rect[0] - (sx * dpr).round() - pad,
            g.physical_rect[1] - (sy * dpr).round() - pad,
            g.physical_rect[2] + pad * 2.0,
            g.physical_rect[3] + pad * 2.0,
        ]
    }

    pub fn needs_work(&self) -> bool {
        self.scene_dirty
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
        if self.reconcile_dirty || !self.tree.dirty.style_cascade.is_empty() {
            self.reconcile_interactive_states();
        }
        let anim = self.timeline.advance(now_s);
        let mut rm = Vec::new();
        self.deferred_removals.retain(|&(n, h)| {
            if !self.tree.is_alive(n) {
                false
            } else if self.timeline.reduce_motion() || self.timeline.is_finished(h) {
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
        if anim > 0
            && self.timeline.any_animated_node(|n| {
                self.timeline.has_active_for(n) && !self.motion.has_slot(n) && self.is_paintable(n)
            })
        {
            self.scene_dirty = true;
        }
        let structural = self.scene_dirty
            || !self.has_ever_painted
            || self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty();
        if !structural && anim == 0 {
            return Ok(FrameOutcome {
                frame_index: self.frame_index,
                idle: true,
                ..Default::default()
            });
        }
        let vp = self.viewport_px();
        self.frame_index += 1;
        atlas.begin_frame(self.frame_index, renderer.completed_fence());
        if !structural && anim > 0 && self.has_ever_painted {
            let (changed, dmg) = self.motion.refresh_from_timeline_damage(&self.timeline);
            if !changed {
                return Ok(FrameOutcome {
                    frame_index: self.frame_index,
                    idle: true,
                    ..Default::default()
                });
            }
            let stats = renderer.render_motion_only(&self.display_list, &self.motion, atlas)?;
            self.last_render_stats = stats;
            self.pacer
                .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
            return Ok(FrameOutcome {
                frame_index: self.frame_index,
                did_render: true,
                motion_only_update: true,
                damage_rect: clamp_damage(dmg, vp),
                render_stats: stats,
                ..Default::default()
            });
        }
        let dpr = self.scale.value().max(1.0);
        let full_damage = !self.has_ever_painted
            || self.tree.dirty.full_paint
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
        let did_cascade = !self.tree.dirty.style_cascade.is_empty();
        if did_cascade {
            resolve_dirty_subtrees(&mut self.tree);
            self.reconcile_interactive_states();
        }
        let did_layout = self.tree.dirty.layout_dirty || !self.has_ever_painted;
        let layout_report = if did_layout {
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
        self.apply_popups();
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
        let frame_damage = if full_damage {
            Some([0.0, 0.0, vp[0] as f32, vp[1] as f32])
        } else {
            clamp_damage(damage, vp).or(Some([0.0, 0.0, vp[0] as f32, vp[1] as f32]))
        };
        self.text_to_editor.clear();
        for (&id, ed) in &self.editors {
            self.text_to_editor
                .insert(ed.target_text_node.unwrap_or(id), id);
        }
        paint_scene(self, shaper, atlas, caret_vis, renderer.completed_fence());
        let stats = renderer.render_frame(&self.display_list, &self.motion, atlas)?;
        self.last_render_stats = stats;
        self.pacer
            .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
        self.tree.clear_all_dirty_queues();
        (self.scene_dirty, self.has_ever_painted) = (false, true);
        Ok(FrameOutcome {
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
        })
    }

    fn apply_popups(&mut self) {
        let dpr = self.scale.value().max(1.0);
        let ups: Vec<_> = self
            .interaction
            .popups
            .entries()
            .iter()
            .filter_map(|p| {
                Some((
                    p.root,
                    p.placement?
                        .compute_origin(self.tree.geometry(p.root)?.local_rect.size, self.viewport),
                ))
            })
            .collect();
        for (node, origin) in ups {
            self.set_world_origin(node, origin);
            let Some(g) = self.tree.geometry(node) else {
                continue;
            };
            let (dx, dy) = (
                (origin.x.0 * dpr).round() - g.physical_rect[0],
                (origin.y.0 * dpr).round() - g.physical_rect[1],
            );
            if dx.abs() <= 0.5 && dy.abs() <= 0.5 {
                continue;
            }
            let mut stack = vec![node];
            while let Some(d) = stack.pop() {
                if let Some(mut dg) = self.tree.geometry(d) {
                    shift_geom(&mut dg, dx, dy, dpr);
                    self.tree.set_geometry(d, dg);
                }
                stack.extend(self.tree.children(d));
            }
        }
    }
}

fn measure_leaf(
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
    pub reactive: ReactiveRuntime,
    pub shaper: TextShaper,
    pub atlas: GlyphAtlas,
    pub resources: ResourceManager,
    windows: GenSlab<Window>,
}

impl App {
    pub fn new() -> Self {
        Self::default()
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
}

fn clamp_damage(rect: Option<[f32; 4]>, vp: [u32; 2]) -> Option<[f32; 4]> {
    let r = rect?;
    let (vw, vh) = (vp[0] as f32, vp[1] as f32);
    let x0 = r[0].clamp(0.0, vw);
    let y0 = r[1].clamp(0.0, vh);
    let x1 = (r[0] + r[2]).clamp(0.0, vw);
    let y1 = (r[1] + r[3]).clamp(0.0, vh);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}
