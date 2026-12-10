use std::sync::Arc;

use ahash::AHashMap;
use taffy::AvailableSpace;

use crate::{
    a11y::A11yProjector,
    animation::{
        AnimationHandle, AnimationTimeline, Easing, MotionTable, PropertyKind, RepeatMode,
        TransitionCurve,
    },
    app::{hud::DebugHud, pacer::FramePacer},
    chart::ChartStore,
    color::{Color, ColorSpace},
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    interaction::{DispatchOutcome, InteractionEngine},
    layout::{LayoutReport, LayoutStore, LeafMeasurer},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    render::{RenderStats, RendererBackend},
    resources::ImageStore,
    scene::{DisplayList, PaintContext, paint_scene},
    style::{NodeStateStyle, StateStyleTarget, cascade::resolve_dirty_subtrees},
    text::{GlyphAtlas, RasterMode, ShapedParagraph, TextEditor, TextShaper, TextStore, TextStyle},
    tree::{
        DomTree, NodeId, NodeKind, WindowId, dirty::DirtyFlags, hitbox::HitboxList,
        scroll::ScrollStore,
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NodeInteractiveKey {
    pressed: bool,
    hovered: bool,
    focused: bool,
    focus_visible: bool,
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
    pub images: ImageStore,
    pub editors: AHashMap<NodeId, TextEditor>,
    pub state_styles: AHashMap<NodeId, NodeStateStyle>,
    pub timeline: AnimationTimeline,
    pub motion: MotionTable,
    pub interaction: InteractionEngine,
    pub a11y: A11yProjector,
    pub display_list: DisplayList,
    pub hitboxes: HitboxList,
    pub pacer: FramePacer,
    pub hud: DebugHud,
    pub viewport: LogicalSize,
    pub scale: ScaleFactor,
    pub clear_color: Color,
    pub raster_mode: RasterMode,
    pub last_render_stats: RenderStats,
    pub frame_index: u64,
    applied_states: AHashMap<NodeId, NodeInteractiveKey>,
    editor_layouts: AHashMap<NodeId, Arc<ShapedParagraph>>,
    deferred_removals: Vec<(NodeId, AnimationHandle)>,
    caret_reset_s: f64,
    last_caret_visible: bool,
    scene_dirty: bool,
    has_ever_painted: bool,
}

impl Window {
    pub fn new(
        id: WindowId,
        title: impl Into<String>,
        viewport: LogicalSize,
        scale: ScaleFactor,
    ) -> Self {
        let title_str = title.into();
        let mut a11y = A11yProjector::new(title_str.clone());
        a11y.set_window_title(title_str.clone());
        Self {
            id,
            title: title_str,
            tree: DomTree::new(id),
            layout: LayoutStore::new(),
            scroll: ScrollStore::new(),
            texts: TextStore::new(),
            charts: ChartStore::new(),
            images: ImageStore::new(),
            editors: AHashMap::new(),
            state_styles: AHashMap::new(),
            timeline: AnimationTimeline::new(),
            motion: MotionTable::new(),
            interaction: InteractionEngine::new(),
            a11y,
            display_list: DisplayList::new(),
            hitboxes: HitboxList::new(),
            pacer: FramePacer::new(60.0),
            hud: DebugHud::new(false),
            viewport,
            scale,
            clear_color: Color::hex(0x0B0F17),
            raster_mode: RasterMode::Grayscale,
            last_render_stats: RenderStats::default(),
            frame_index: 0,
            applied_states: AHashMap::new(),
            editor_layouts: AHashMap::new(),
            deferred_removals: Vec::new(),
            caret_reset_s: 0.0,
            last_caret_visible: true,
            scene_dirty: true,
            has_ever_painted: false,
        }
    }

    pub fn viewport_px(&self) -> [u32; 2] {
        let dpr = self.scale.value().max(1.0);
        [
            (self.viewport.width.value() * dpr).round().max(1.0) as u32,
            (self.viewport.height.value() * dpr).round().max(1.0) as u32,
        ]
    }

    pub fn mark_scene_dirty(&mut self) {
        self.scene_dirty = true;
        self.pacer.request_redraw();
    }

    pub fn set_state_style(&mut self, node: NodeId, style: NodeStateStyle) {
        self.state_styles.insert(node, style);
        self.applied_states.entry(node).or_default();
        self.mark_scene_dirty();
    }

    pub fn remove_state_style(&mut self, node: NodeId) {
        self.state_styles.remove(&node);
        self.applied_states.remove(&node);
    }

    pub fn set_pointer_transparent_subtree(&mut self, root: NodeId, transparent: bool) {
        if !self.tree.is_alive(root) {
            return;
        }
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Ok(rare) = self.tree.rare_mut(node) {
                rare.pointer_transparent = transparent;
            }
            let mut c = self.tree.first_child(node);
            while let Some(child) = c {
                stack.push(child);
                c = self.tree.next_sibling(child);
            }
        }
        self.mark_scene_dirty();
    }

    pub fn schedule_exit_removal(&mut self, node: NodeId, handle: AnimationHandle) {
        if !self.tree.is_alive(node) {
            return;
        }
        self.interaction.on_node_removed(&self.tree, node);
        self.set_pointer_transparent_subtree(node, true);
        if self.timeline.reduce_motion() || self.timeline.is_finished(handle) {
            self.remove_node(node);
            return;
        }
        self.deferred_removals.retain(|&(n, _)| n != node);
        self.deferred_removals.push((node, handle));
        self.pacer.request_redraw();
    }

    pub fn set_editor_text(&mut self, editor_node: NodeId, text: &str) {
        let Some(editor) = self.editors.get_mut(&editor_node) else {
            return;
        };
        editor.set_text(text);
        let target = editor.target_text_node().unwrap_or(editor_node);
        let (display, spans) = editor.display_text_and_spans();
        let mut content = self.texts.get(target).cloned().unwrap_or_default();
        content.text = display.into();
        content.spans = spans;
        content.version = content.version.wrapping_add(1);
        self.texts.set(target, content);
        self.tree
            .mark_dirty(target, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        self.caret_reset_s = self.timeline.now_s();
        self.mark_scene_dirty();
    }

    pub fn resize(&mut self, viewport: LogicalSize, scale: ScaleFactor) {
        if self.viewport == viewport && self.scale == scale {
            return;
        }
        self.viewport = viewport;
        self.scale = scale;
        let root = self.tree.root();
        self.tree
            .mark_dirty(root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        self.mark_scene_dirty();
    }

    pub fn remove_node(&mut self, node: NodeId) {
        self.interaction.on_node_removed(&self.tree, node);
        if let Ok(removed) = self.tree.remove_subtree(node) {
            for n in removed.nodes {
                self.timeline.cancel_node(n);
                self.layout.remove_node(n);
                self.texts.remove(n);
                self.charts.remove(n);
                self.images.remove(n);
                self.editors.remove(&n);
                self.editor_layouts.remove(&n);
                self.state_styles.remove(&n);
                self.applied_states.remove(&n);
                self.scroll.remove_node(n);
                self.deferred_removals.retain(|&(dn, _)| dn != n);
            }
        }
        self.mark_scene_dirty();
    }

    pub fn handle_input(&mut self, input: &InputKind) -> DispatchOutcome {
        let mut editor_handled = false;
        let mut editor_emit: Option<(NodeId, String)> = None;

        if let InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            text,
            ..
        } = input
            && let Some(focused) = self.interaction.focus.focused()
            && let Some(editor) = self.editors.get_mut(&focused)
        {
            let ts_ms = (self.timeline.now_s() * 1000.0) as u64;
            let shift = modifiers.contains(Modifiers::SHIFT);
            let word = modifiers.contains(Modifiers::CTRL);
            let cmd = modifiers.primary_command();
            let mut text_mutated = false;
            let mut caret_or_sel_moved = false;
            match code {
                KeyCode::Backspace => {
                    text_mutated = editor.backspace(word, ts_ms);
                    caret_or_sel_moved = true;
                }
                KeyCode::Delete => {
                    text_mutated = editor.delete_forward(word, ts_ms);
                    caret_or_sel_moved = true;
                }
                KeyCode::ArrowLeft => {
                    editor.move_left(word, shift);
                    caret_or_sel_moved = true;
                }
                KeyCode::ArrowRight => {
                    editor.move_right(word, shift);
                    caret_or_sel_moved = true;
                }
                KeyCode::Home => {
                    editor.move_home(shift);
                    caret_or_sel_moved = true;
                }
                KeyCode::End => {
                    editor.move_end(shift);
                    caret_or_sel_moved = true;
                }
                KeyCode::KeyA if cmd => {
                    editor.select_all();
                    caret_or_sel_moved = true;
                }
                KeyCode::KeyZ if cmd && shift => {
                    text_mutated = editor.redo();
                    caret_or_sel_moved = text_mutated;
                }
                KeyCode::KeyZ if cmd => {
                    text_mutated = editor.undo();
                    caret_or_sel_moved = text_mutated;
                }
                KeyCode::KeyY if cmd => {
                    text_mutated = editor.redo();
                    caret_or_sel_moved = text_mutated;
                }
                _ => {
                    if !cmd
                        && !modifiers.contains(Modifiers::ALT)
                        && let Some(t) = text.as_ref()
                        && !t.is_empty()
                        && !t.chars().all(|c| c.is_control())
                    {
                        text_mutated = editor.insert_text(t.as_str(), ts_ms);
                        caret_or_sel_moved = text_mutated;
                    }
                }
            }
            if text_mutated || caret_or_sel_moved {
                let target_text = editor.target_text_node().unwrap_or(focused);
                if text_mutated {
                    let (display, spans) = editor.display_text_and_spans();
                    let mut content = self.texts.get(target_text).cloned().unwrap_or_default();
                    content.text = display.into();
                    content.spans = spans;
                    content.version = content.version.wrapping_add(1);
                    self.texts.set(target_text, content);
                    self.tree
                        .mark_dirty(target_text, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                    editor_emit = Some((focused, editor.text()));
                }
                self.caret_reset_s = self.timeline.now_s();
                self.mark_scene_dirty();
                editor_handled = true;
            }
        }

        let mut outcome =
            self.interaction
                .dispatch_input(&self.tree, &self.hitboxes, &mut self.scroll, input);

        if let Some((ed_node, next_text)) = editor_emit {
            self.interaction.emit_editor_change(ed_node, &next_text);
        }

        match input {
            InputKind::PointerDown {
                position,
                button: PointerButton::Primary,
                modifiers,
            } => {
                if let Some(focused) = self.interaction.focus.focused()
                    && self.editors.contains_key(&focused)
                    && let Some(target) = outcome.target
                    && (target == focused || self.tree.is_ancestor(focused, target))
                    && let Some(layout) = self.editor_layouts.get(&focused).cloned()
                {
                    let text_node = self
                        .editors
                        .get(&focused)
                        .and_then(|e| e.target_text_node())
                        .unwrap_or(focused);
                    if let Some(local) = self.world_to_node_local(text_node, *position)
                        && let Some(editor) = self.editors.get_mut(&focused)
                    {
                        match self.interaction.last_click_count() {
                            2 => editor.select_word_at(local, &layout),
                            c if c >= 3 => editor.select_all(),
                            _ => editor.pointer_hit(
                                local,
                                modifiers.contains(Modifiers::SHIFT),
                                &layout,
                            ),
                        }
                        self.caret_reset_s = self.timeline.now_s();
                        self.mark_scene_dirty();
                    }
                }
            }
            InputKind::PointerMove { position, .. } => {
                if let Some(focused) = self.interaction.focus.focused()
                    && self.editors.contains_key(&focused)
                    && let Some(pressed) = self.interaction.pressed_node()
                    && (pressed == focused || self.tree.is_ancestor(focused, pressed))
                    && let Some(layout) = self.editor_layouts.get(&focused).cloned()
                {
                    let text_node = self
                        .editors
                        .get(&focused)
                        .and_then(|e| e.target_text_node())
                        .unwrap_or(focused);
                    if let Some(local) = self.world_to_node_local(text_node, *position)
                        && let Some(editor) = self.editors.get_mut(&focused)
                    {
                        editor.pointer_hit(local, true, &layout);
                        self.caret_reset_s = self.timeline.now_s();
                        self.mark_scene_dirty();
                    }
                }
            }
            _ => {}
        }

        if editor_handled {
            outcome.handled = true;
        }
        if outcome.focus_changed {
            self.caret_reset_s = self.timeline.now_s();
        }
        if outcome.scroll_changed || outcome.focus_changed {
            self.mark_scene_dirty();
        } else if outcome.hovered_changed || outcome.handled {
            self.pacer.request_redraw();
        }

        if let InputKind::Ime(ime) = input
            && let Some(focused) = self.interaction.focus.focused()
            && let Some(editor) = self.editors.get_mut(&focused)
        {
            let ts_ms = (self.timeline.now_s() * 1000.0) as u64;
            if editor.handle_ime(ime.clone(), ts_ms) {
                let target_text = editor.target_text_node().unwrap_or(focused);
                let (display, spans) = editor.display_text_and_spans();
                let mut content = self.texts.get(target_text).cloned().unwrap_or_default();
                content.text = display.into();
                content.spans = spans;
                content.version = content.version.wrapping_add(1);
                self.texts.set(target_text, content);
                self.tree
                    .mark_dirty(target_text, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                let next_text = editor.text();
                self.caret_reset_s = self.timeline.now_s();
                self.mark_scene_dirty();
                self.interaction.emit_editor_change(focused, &next_text);
            }
        }

        self.reconcile_interactive_states();
        outcome
    }

    fn world_to_node_local(&self, node: NodeId, world_point: LogicalPoint) -> Option<LogicalPoint> {
        let geom = self.tree.geometry(node)?;
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        let mut cur = self.tree.parent(node);
        let mut guard = 0usize;
        while let Some(anc) = cur {
            guard += 1;
            if guard > 4096 {
                break;
            }
            if let Some(s) = self.scroll.get(anc) {
                sx += s.offset.x.value();
                sy += s.offset.y.value();
            }
            cur = self.tree.parent(anc);
        }
        Some(LogicalPoint::new(
            px(world_point.x.value() - (geom.world_rect.origin.x.value() - sx)),
            px(world_point.y.value() - (geom.world_rect.origin.y.value() - sy)),
        ))
    }

    pub fn reconcile_interactive_states(&mut self) {
        if self.state_styles.is_empty() {
            return;
        }
        let nodes: Vec<NodeId> = self.state_styles.keys().copied().collect();
        let focused_node = self.interaction.focus.focused();
        let focus_visible_global = self.interaction.focus.focus_visible();
        let pressed_node = self.interaction.pressed_node();

        for node in nodes {
            if !self.tree.is_alive(node) {
                self.state_styles.remove(&node);
                self.applied_states.remove(&node);
                continue;
            }
            let match_within = self
                .state_styles
                .get(&node)
                .is_some_and(|s| s.match_focus_within);
            let disabled = self.tree.inherited_style(node).is_some_and(|s| !s.enabled);
            let focused = !disabled
                && focused_node
                    .is_some_and(|f| f == node || (match_within && self.tree.is_ancestor(node, f)));
            let focus_visible = focused && focus_visible_global;
            let hovered = !disabled && self.interaction.is_hovered(node);
            let pressed = !disabled
                && hovered
                && pressed_node.is_some_and(|p| p == node || self.tree.is_ancestor(node, p));

            let next_key = NodeInteractiveKey {
                pressed,
                hovered,
                focused,
                focus_visible,
            };
            let prev_key = self.applied_states.get(&node).copied().unwrap_or_default();
            if prev_key == next_key {
                continue;
            }
            self.applied_states.insert(node, next_key);

            let Some(style) = self.state_styles.get(&node).cloned() else {
                continue;
            };
            let target = resolve_state_target(&style, next_key);
            let dur = if prev_key.pressed != next_key.pressed {
                style.press_duration_s
            } else {
                style.hover_duration_s
            };
            let vis = self.tree.visual_style(node);
            let rest_bg = style
                .rest
                .fill
                .or_else(|| vis.map(|v| v.background))
                .unwrap_or(Color::TRANSPARENT);
            let rest_border = style
                .rest
                .border_color
                .or_else(|| vis.map(|v| v.rim.map_or(v.border.color, |r| r.base_hairline)))
                .unwrap_or(Color::TRANSPARENT);

            let cur = self.timeline.node_motion(node);
            let curve = TransitionCurve::Timed {
                duration_s: dur,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            };

            let any_fill = style.rest.fill.is_some()
                || style.hover.is_some_and(|t| t.fill.is_some())
                || style.pressed.is_some_and(|t| t.fill.is_some())
                || style.focused.is_some_and(|t| t.fill.is_some());
            if any_fill {
                let to_fill = target.fill.unwrap_or(rest_bg);
                let from_fill = cur.fill.unwrap_or(rest_bg);
                self.timeline.start_color(
                    Some(node),
                    PropertyKind::Fill,
                    from_fill,
                    to_fill,
                    ColorSpace::Oklab,
                    dur,
                    Easing::EaseOut,
                    RepeatMode::Once,
                    0.0,
                );
            }

            let any_border = style.rest.border_color.is_some()
                || style.hover.is_some_and(|t| t.border_color.is_some())
                || style.pressed.is_some_and(|t| t.border_color.is_some())
                || style.focused.is_some_and(|t| t.border_color.is_some());
            if any_border {
                let to_border = target.border_color.unwrap_or(rest_border);
                let from_border = cur.border_color.unwrap_or(rest_border);
                self.timeline.start_color(
                    Some(node),
                    PropertyKind::BorderColor,
                    from_border,
                    to_border,
                    ColorSpace::Oklab,
                    dur,
                    Easing::EaseOut,
                    RepeatMode::Once,
                    0.0,
                );
            }

            let any_rim = style.rest.rim_boost.is_some()
                || style.hover.is_some_and(|t| t.rim_boost.is_some())
                || style.pressed.is_some_and(|t| t.rim_boost.is_some())
                || style.focused.is_some_and(|t| t.rim_boost.is_some());
            if any_rim {
                let to_rim = target.rim_boost.unwrap_or(1.0);
                let from_rim = cur.rim_boost.unwrap_or(1.0);
                self.timeline.start_scalar(
                    Some(node),
                    PropertyKind::RimBoost,
                    from_rim,
                    to_rim,
                    curve,
                    0.0,
                );
            }

            let any_scale = style.rest.scale.is_some()
                || style.hover.is_some_and(|t| t.scale.is_some())
                || style.pressed.is_some_and(|t| t.scale.is_some())
                || style.focused.is_some_and(|t| t.scale.is_some());
            if any_scale {
                let to_scale = target.scale.unwrap_or(1.0);
                self.timeline.start_scalar(
                    Some(node),
                    PropertyKind::ScaleX,
                    cur.scale.x,
                    to_scale,
                    curve,
                    0.0,
                );
                self.timeline.start_scalar(
                    Some(node),
                    PropertyKind::ScaleY,
                    cur.scale.y,
                    to_scale,
                    curve,
                    0.0,
                );
            }

            let any_ty = style.rest.translate_y.is_some()
                || style.hover.is_some_and(|t| t.translate_y.is_some())
                || style.pressed.is_some_and(|t| t.translate_y.is_some())
                || style.focused.is_some_and(|t| t.translate_y.is_some());
            if any_ty {
                let to_ty = target.translate_y.unwrap_or(0.0);
                self.timeline.start_scalar(
                    Some(node),
                    PropertyKind::TranslateY,
                    cur.translate.y,
                    to_ty,
                    curve,
                    0.0,
                );
            }

            let any_opacity = style.rest.opacity.is_some()
                || style.hover.is_some_and(|t| t.opacity.is_some())
                || style.pressed.is_some_and(|t| t.opacity.is_some())
                || style.focused.is_some_and(|t| t.opacity.is_some());
            if any_opacity {
                let to_op = target.opacity.unwrap_or(1.0);
                let from_op = cur.opacity.unwrap_or(1.0);
                self.timeline.start_scalar(
                    Some(node),
                    PropertyKind::Opacity,
                    from_op,
                    to_op,
                    curve,
                    0.0,
                );
            }

            if (prev_key.focus_visible != next_key.focus_visible && style.focus_ring.is_some())
                || !self.motion.has_slot(node)
            {
                self.scene_dirty = true;
            }
            self.pacer.request_redraw();
        }
    }

    pub fn text_byte_index_at(
        &self,
        node: NodeId,
        world_point: LogicalPoint,
        shaper: &mut TextShaper,
    ) -> Option<usize> {
        let content = self.texts.get(node)?;
        let geom = self.tree.geometry(node)?;
        let style = content.style_override.clone().unwrap_or_else(|| {
            self.tree
                .inherited_style(node)
                .map(|s| TextStyle::from_inherited(s.as_ref()))
                .unwrap_or_default()
        });
        let max_w = (geom.world_rect.size.width.value() > 0.0)
            .then_some(geom.world_rect.size.width.value());
        let shaped = shaper.shape(&content.text, &content.spans, &style, max_w);
        let local = LogicalPoint::new(
            px(world_point.x.value() - geom.world_rect.origin.x.value()),
            px(world_point.y.value() - geom.world_rect.origin.y.value()),
        );
        Some(shaped.hit_test(local).byte_index)
    }

    fn is_node_paintable(&self, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if !self.tree.is_alive(id) {
                return false;
            }
            if self
                .tree
                .layout_style(id)
                .is_none_or(|ls| ls.taffy.display == taffy::style::Display::None)
            {
                return false;
            }
            if self.tree.visual_style(id).is_some_and(|v| v.opacity <= 0.0) {
                return false;
            }
            cur = self.tree.parent(id);
        }
        true
    }

    pub fn needs_work(&self) -> bool {
        let tree_dirty = self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty();
        self.scene_dirty
            || !self.has_ever_painted
            || tree_dirty
            || self.timeline.has_active()
            || !self.deferred_removals.is_empty()
            || self.scroll.has_active_inertia()
            || self.pacer.needs_redraw(self.timeline.has_active())
    }

    pub fn step_frame(
        &mut self,
        now_s: f64,
        dt_s: f64,
        shaper: &mut TextShaper,
        atlas: &mut GlyphAtlas,
        renderer: &mut dyn RendererBackend,
    ) -> Result<FrameOutcome, crate::error::RenderError> {
        self.interaction.set_clock(now_s);
        self.reconcile_interactive_states();
        let anim_updated = self.timeline.advance(now_s);
        let inertia_moved = self.scroll.step_inertia(dt_s as f32);
        if !inertia_moved.is_empty() {
            self.scene_dirty = true;
        }

        if !self.deferred_removals.is_empty() {
            let mut to_remove = Vec::new();
            self.deferred_removals.retain(|&(node, handle)| {
                if !self.tree.is_alive(node) {
                    return false;
                }
                if self.timeline.reduce_motion() || self.timeline.is_finished(handle) {
                    to_remove.push(node);
                    false
                } else {
                    true
                }
            });
            for node in to_remove {
                self.remove_node(node);
            }
        }

        let focused_has_editor = self
            .interaction
            .focus
            .focused()
            .is_some_and(|f| self.editors.contains_key(&f));
        let caret_visible = if !focused_has_editor || self.timeline.reduce_motion() {
            true
        } else {
            (((now_s - self.caret_reset_s).max(0.0) / 0.53) as u64).is_multiple_of(2)
        };
        if focused_has_editor && caret_visible != self.last_caret_visible {
            self.last_caret_visible = caret_visible;
            self.scene_dirty = true;
        }

        if anim_updated > 0 {
            let unbound_animated = self.timeline.animated_nodes().into_iter().any(|n| {
                self.timeline.has_active_for(n)
                    && !self.motion.has_slot(n)
                    && self.is_node_paintable(n)
            });
            if unbound_animated {
                self.scene_dirty = true;
            }
        }

        let tree_dirty = self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty();
        let structural_dirty = self.scene_dirty || !self.has_ever_painted || tree_dirty;

        if !structural_dirty && anim_updated == 0 {
            self.pacer.record_idle();
            return Ok(FrameOutcome {
                frame_index: self.frame_index,
                idle: true,
                ..Default::default()
            });
        }

        self.frame_index += 1;
        shaper.begin_frame();
        atlas.begin_frame(self.frame_index, renderer.completed_fence());

        if !structural_dirty && anim_updated > 0 && self.has_ever_painted {
            let motion_changed = self.motion.refresh_from_timeline(&self.timeline);
            if motion_changed {
                let stats = renderer.render_frame(&self.display_list, &self.motion, atlas)?;
                self.last_render_stats = stats;
                self.pacer
                    .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
                return Ok(FrameOutcome {
                    frame_index: self.frame_index,
                    did_render: true,
                    motion_only_update: true,
                    render_stats: stats,
                    ..Default::default()
                });
            }
        }

        let did_cascade = !self.tree.dirty.style_cascade.is_empty();
        if did_cascade {
            resolve_dirty_subtrees(&mut self.tree);
        }

        let did_layout = self.tree.dirty.layout_dirty || !self.has_ever_painted;
        let layout_report = if did_layout {
            let mut text_sizes = collect_text_measure_cache(&self.tree, &self.texts, shaper);
            let mut cached_measurer = CachedTextMeasurer {
                sizes: &mut text_sizes,
                images: &self.images,
            };
            self.layout.compute(
                &mut self.tree,
                &mut self.scroll,
                self.viewport,
                self.scale,
                &mut cached_measurer,
            )
        } else {
            LayoutReport::default()
        };

        self.apply_popup_placements();

        let vp_px = self.viewport_px();
        let fence = renderer.completed_fence();
        let focused_node = self.interaction.focus.focused();
        let focus_visible = self.interaction.focus.focus_visible();
        {
            let mut paint_ctx = PaintContext {
                tree: &self.tree,
                scroll: &self.scroll,
                texts: &self.texts,
                charts: &self.charts,
                images: &self.images,
                editors: &self.editors,
                editor_layouts: &mut self.editor_layouts,
                state_styles: &self.state_styles,
                focused_node,
                focus_visible,
                caret_visible,
                shaper,
                atlas,
                timeline: &self.timeline,
                motion: &mut self.motion,
                scale: self.scale,
                viewport_px: vp_px,
                clear_color: self.clear_color,
                gpu_fence: fence,
                raster_mode: self.raster_mode,
            };
            paint_scene(&mut paint_ctx, &mut self.display_list, &mut self.hitboxes);
        }

        self.hud.emit_overlay(
            &mut self.display_list,
            shaper,
            atlas,
            self.scale,
            self.pacer.stats(),
            self.last_render_stats,
            fence,
        );

        let stats = renderer.render_frame(&self.display_list, &self.motion, atlas)?;
        self.last_render_stats = stats;
        self.pacer
            .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
        self.tree.dirty.clear_all();
        self.scene_dirty = false;
        self.has_ever_painted = true;

        Ok(FrameOutcome {
            frame_index: self.frame_index,
            did_cascade,
            did_layout,
            did_paint: true,
            did_render: true,
            motion_only_update: false,
            idle: false,
            layout_report,
            render_stats: stats,
        })
    }

    fn apply_popup_placements(&mut self) {
        let updates: Vec<(NodeId, crate::math::LogicalPoint)> = self
            .interaction
            .popups
            .entries()
            .iter()
            .filter_map(|p| {
                let placement = p.placement?;
                let geom = self.tree.geometry(p.root)?;
                let origin = placement.compute_origin(geom.local_rect.size, self.viewport);
                Some((p.root, origin))
            })
            .collect();
        for (node, origin) in updates {
            if let Some(mut geom) = self.tree.geometry(node) {
                let dx = origin.x.value() - geom.world_rect.origin.x.value();
                let dy = origin.y.value() - geom.world_rect.origin.y.value();
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    geom.world_rect.origin = origin;
                    self.tree.set_geometry(node, geom);
                    offset_descendants(&mut self.tree, node, dx, dy);
                }
            }
        }
    }
}

fn resolve_state_target(style: &NodeStateStyle, key: NodeInteractiveKey) -> StateStyleTarget {
    let mut target = style.rest;
    if key.focused
        && let Some(f) = style.focused
    {
        target = target.overlay(f);
    }
    if key.hovered
        && let Some(h) = style.hover
    {
        target = target.overlay(h);
    }
    if key.pressed
        && let Some(p) = style.pressed
    {
        target = target.overlay(p);
    }
    target
}

fn offset_descendants(tree: &mut DomTree, root: NodeId, dx: f32, dy: f32) {
    let mut stack = Vec::new();
    let mut c = tree.first_child(root);
    while let Some(child) = c {
        stack.push(child);
        c = tree.next_sibling(child);
    }
    while let Some(node) = stack.pop() {
        if let Some(mut g) = tree.geometry(node) {
            g.world_rect.origin.x = px(g.world_rect.origin.x.value() + dx);
            g.world_rect.origin.y = px(g.world_rect.origin.y.value() + dy);
            tree.set_geometry(node, g);
        }
        let mut ch = tree.first_child(node);
        while let Some(child) = ch {
            stack.push(child);
            ch = tree.next_sibling(child);
        }
    }
}

struct TextMeasureRecord {
    text: smol_str::SmolStr,
    spans: Vec<crate::text::TextSpan>,
    style: TextStyle,
    unwrapped_size: LogicalSize,
}

fn collect_text_measure_cache<'a>(
    tree: &DomTree,
    texts: &TextStore,
    shaper: &'a mut TextShaper,
) -> (AHashMap<NodeId, TextMeasureRecord>, &'a mut TextShaper) {
    let mut map = AHashMap::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if let Some(NodeKind::Text(_)) = tree.kind(node)
            && let Some(content) = texts.get(node)
        {
            let style = content.style_override.clone().unwrap_or_else(|| {
                tree.inherited_style(node)
                    .map(|s| TextStyle::from_inherited(s.as_ref()))
                    .unwrap_or_default()
            });
            let shaped = shaper.shape(&content.text, &content.spans, &style, None);
            map.insert(
                node,
                TextMeasureRecord {
                    text: content.text.clone(),
                    spans: content.spans.clone(),
                    style,
                    unwrapped_size: LogicalSize::new(px(shaped.width), px(shaped.height)),
                },
            );
        }
        let mut c = tree.first_child(node);
        while let Some(child) = c {
            stack.push(child);
            c = tree.next_sibling(child);
        }
    }
    (map, shaper)
}

struct CachedTextMeasurer<'a> {
    sizes: &'a mut (AHashMap<NodeId, TextMeasureRecord>, &'a mut TextShaper),
    images: &'a ImageStore,
}

impl LeafMeasurer for CachedTextMeasurer<'_> {
    fn measure_text(
        &mut self,
        node: NodeId,
        _text_id: crate::tree::TextNodeId,
        known: taffy::Size<Option<f32>>,
        available: taffy::Size<AvailableSpace>,
    ) -> LogicalSize {
        let Some(rec) = self.sizes.0.get(&node) else {
            return LogicalSize::ZERO;
        };
        let max_w = known.width.or(match available.width {
            AvailableSpace::Definite(w) => Some(w),
            AvailableSpace::MinContent => Some(0.0),
            AvailableSpace::MaxContent => None,
        });
        if max_w.is_none() || max_w.is_some_and(|w| w >= rec.unwrapped_size.width.value()) {
            return LogicalSize::new(
                px(known.width.unwrap_or(rec.unwrapped_size.width.value())),
                px(known.height.unwrap_or(rec.unwrapped_size.height.value())),
            );
        }
        let shaped = self.sizes.1.shape(&rec.text, &rec.spans, &rec.style, max_w);
        LogicalSize::new(
            px(known.width.unwrap_or(shaped.width)),
            px(known.height.unwrap_or(shaped.height)),
        )
    }

    fn measure_image(
        &mut self,
        node: NodeId,
        _image_id: crate::tree::ImageNodeId,
        known: taffy::Size<Option<f32>>,
        _available: taffy::Size<AvailableSpace>,
    ) -> LogicalSize {
        let intrinsic = self
            .images
            .get(node)
            .map(|c| (c.image.width as f32, c.image.height as f32))
            .unwrap_or((0.0, 0.0));
        match (known.width, known.height) {
            (Some(w), Some(h)) => LogicalSize::new(px(w), px(h)),
            (Some(w), None) => {
                let h = if intrinsic.0 > 0.0 {
                    w * (intrinsic.1 / intrinsic.0)
                } else {
                    0.0
                };
                LogicalSize::new(px(w), px(h))
            }
            (None, Some(h)) => {
                let w = if intrinsic.1 > 0.0 {
                    h * (intrinsic.0 / intrinsic.1)
                } else {
                    0.0
                };
                LogicalSize::new(px(w), px(h))
            }
            (None, None) => LogicalSize::new(px(intrinsic.0), px(intrinsic.1)),
        }
    }
}
