use std::sync::Arc;

use ahash::AHashMap;
use smol_str::{SmolStr, format_smolstr};
use taffy::{AvailableSpace, style::Display};

use crate::{
    a11y::A11yProjector,
    animation::{
        AnimationHandle, AnimationTimeline, Easing, MotionTable, PropertyKind, RepeatMode,
        TransitionCurve,
    },
    app::{hud::DebugHud, pacer::FramePacer},
    chart::ChartStore,
    color::{Color, ColorSpace},
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta},
    interaction::{
        DispatchOutcome, InteractionEngine, PopupId,
        router::{dispatch_window_input, emit_focus_diff},
    },
    layout::{LayoutReport, LayoutStore, LeafMeasurer},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{Clipboard, EditorImeSnapshot, ImeInputPurpose, MemoryClipboard},
    render::{RenderStats, RendererBackend},
    resources::ImageStore,
    scene::{DisplayList, PaintContext, paint_scene},
    style::{NodeStateStyle, StateStyleTarget, cascade::resolve_dirty_subtrees},
    text::{
        GlyphAtlas, RasterMode, ShapedParagraph, TextEditor, TextInputFilter, TextShaper,
        TextStore, TextStyle,
    },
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
    clipboard: Box<dyn Clipboard>,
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
            clipboard: Box::new(MemoryClipboard::new()),
            applied_states: AHashMap::new(),
            editor_layouts: AHashMap::new(),
            deferred_removals: Vec::new(),
            caret_reset_s: 0.0,
            last_caret_visible: true,
            scene_dirty: true,
            has_ever_painted: false,
        }
    }

    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.clipboard = clipboard;
    }

    pub fn clipboard_mut(&mut self) -> &mut dyn Clipboard {
        self.clipboard.as_mut()
    }

    pub fn node_screen_rect(&self, node: NodeId) -> LogicalRect {
        let mut rect = self
            .tree
            .geometry(node)
            .map_or(LogicalRect::ZERO, |g| g.world_rect);
        let (sx, sy) = self.ancestor_scroll_offset(node);
        rect.origin.x = px(rect.origin.x.value() - sx);
        rect.origin.y = px(rect.origin.y.value() - sy);
        rect
    }

    pub fn capture_pointer(&mut self, node: NodeId) {
        if self.tree.is_alive(node) {
            self.interaction.capture_pointer(node);
            if self.interaction.pressed_node().is_some() {
                self.interaction.set_pressed_node(Some(node));
            }
        }
    }

    pub fn release_pointer(&mut self, node: NodeId) {
        self.interaction.release_pointer(node);
    }

    pub fn focus_node(&mut self, node: NodeId, focus_visible: bool) -> bool {
        if !self.tree.is_alive(node) {
            return false;
        }
        let prev = self.interaction.focus.focused();
        if !self
            .interaction
            .focus
            .focus(&self.tree, node, focus_visible)
        {
            return false;
        }
        let next = self.interaction.focus.focused();
        if prev != next {
            emit_focus_diff(self, prev, next);
            self.caret_reset_s = self.timeline.now_s();
            if let Some(f) = next
                && let Some(ed) = self.editors.get_mut(&f)
            {
                ed.request_scroll_to_caret();
            }
            self.mark_scene_dirty();
        }
        true
    }

    pub fn focus_editor_at(
        &mut self,
        node: NodeId,
        world_point: LogicalPoint,
        extend: bool,
        click_count: u8,
    ) {
        if !self.tree.is_alive(node) {
            return;
        }
        self.focus_node(node, false);
        if self.editors.contains_key(&node) {
            self.capture_pointer(node);
            self.apply_editor_pointer_hit(node, world_point, extend, click_count);
        }
        self.caret_reset_s = self.timeline.now_s();
        self.mark_scene_dirty();
    }

    pub fn clear_editor(&mut self, node: NodeId, refocus: bool) {
        if !self.tree.is_alive(node) {
            return;
        }
        let ts_ms = (self.timeline.now_s() * 1000.0) as u64;
        let cleared = self
            .editors
            .get_mut(&node)
            .is_some_and(|ed| ed.clear(ts_ms));
        if cleared {
            self.sync_editor_visuals(node);
            self.interaction.emit_editor_change(node, "");
        }
        if refocus {
            self.focus_node(node, false);
        }
        self.caret_reset_s = self.timeline.now_s();
        self.mark_scene_dirty();
    }

    pub fn set_editor_text_undoable(
        &mut self,
        node: NodeId,
        text: &str,
        emit_change: bool,
    ) -> bool {
        if !self.tree.is_alive(node) {
            return false;
        }
        let ts_ms = (self.timeline.now_s() * 1000.0) as u64;
        let changed = self
            .editors
            .get_mut(&node)
            .is_some_and(|ed| ed.set_text_undoable(text, ts_ms));
        if changed {
            self.sync_editor_visuals(node);
            if emit_change && let Some(next) = self.editors.get(&node).map(TextEditor::text) {
                self.interaction.emit_editor_change(node, &next);
            }
            self.caret_reset_s = self.timeline.now_s();
            self.mark_scene_dirty();
        }
        changed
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

    pub fn close_popup(&mut self, id: PopupId) -> Vec<PopupId> {
        let closed = self.interaction.popups.take_closed(id);
        let mut ids = Vec::with_capacity(closed.len());
        for (pid, _, cb) in closed {
            if let Some(mut f) = cb {
                f(pid, self);
            }
            ids.push(pid);
        }
        ids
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

    fn mark_exiting_subtree(&mut self, root: NodeId) {
        if !self.tree.is_alive(root) {
            return;
        }
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Ok(rare) = self.tree.rare_mut(node) {
                rare.pointer_transparent = true;
                rare.focus_policy = crate::tree::FocusPolicy::None;
                rare.a11y_role = None;
                rare.a11y_label = None;
                rare.a11y_value = None;
            }
            let mut c = self.tree.first_child(node);
            while let Some(child) = c {
                stack.push(child);
                c = self.tree.next_sibling(child);
            }
        }
        self.mark_scene_dirty();
    }

    fn freeze_exit_node_position(&mut self, node: NodeId) {
        let Some(ls) = self.tree.layout_style(node) else {
            return;
        };
        if ls.taffy.position != taffy::style::Position::Absolute {
            return;
        }
        let auto = taffy::style::LengthPercentageAuto::auto();
        if ls.taffy.inset.right != auto || ls.taffy.inset.bottom != auto {
            return;
        }
        let Some(geom) = self.tree.geometry(node) else {
            return;
        };
        let parent_origin = self
            .tree
            .parent(node)
            .and_then(|p| self.tree.geometry(p))
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        let local_origin = LogicalPoint::new(
            px(geom.world_rect.origin.x.value() - parent_origin.x.value()),
            px(geom.world_rect.origin.y.value() - parent_origin.y.value()),
        );
        self.tree.set_layout_inset_silent(node, local_origin);
        let dpr = self.scale.value().max(1.0);
        self.layout.set_node_location_px(
            node,
            (local_origin.x.value() * dpr).round(),
            (local_origin.y.value() * dpr).round(),
        );
    }

    pub fn schedule_exit_removal(&mut self, node: NodeId, handle: AnimationHandle) {
        if !self.tree.is_alive(node) {
            return;
        }
        self.interaction
            .popups
            .remove_entries_in_subtree(&self.tree, node);
        self.interaction.on_node_removed(&self.tree, node);
        if self.timeline.reduce_motion() || self.timeline.is_finished(handle) {
            self.remove_node(node);
            return;
        }
        self.freeze_exit_node_position(node);
        self.mark_exiting_subtree(node);
        self.deferred_removals.retain(|&(n, _)| n != node);
        self.deferred_removals.push((node, handle));
        self.pacer.request_redraw();
    }

    pub fn set_editor_text(&mut self, editor_node: NodeId, text: &str) {
        let Some(editor) = self.editors.get_mut(&editor_node) else {
            return;
        };
        editor.set_text(text);
        self.sync_editor_visuals(editor_node);
        self.caret_reset_s = self.timeline.now_s();
        self.mark_scene_dirty();
    }

    pub fn sync_editor_visuals(&mut self, editor_node: NodeId) {
        let Some(editor) = self.editors.get(&editor_node) else {
            return;
        };
        let target = editor.target_text_node().unwrap_or(editor_node);
        let (display, spans) = editor.display_text_and_spans();
        let raw_text = SmolStr::from(editor.text());
        let has_content = !editor.buffer().is_empty() || editor.ime().is_composing();
        let clear_btn = editor.clear_button_node();
        let counter_node = editor.counter_text_node();
        let count_info = editor.max_chars().map(|max| (editor.char_count(), max));

        let mut content = self.texts.get(target).cloned().unwrap_or_default();
        content.text = display.into();
        content.spans = spans;
        content.version = content.version.wrapping_add(1);
        self.texts.set(target, content);
        self.tree
            .mark_dirty(target, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        if let Ok(rare) = self.tree.rare_mut(target) {
            rare.a11y_value = Some(raw_text);
        }

        if let Some(btn) = clear_btn
            && self.tree.is_alive(btn)
            && let Some(ls) = self.tree.layout_style(btn)
        {
            let desired = if has_content {
                Display::Flex
            } else {
                Display::None
            };
            if ls.taffy.display != desired {
                let mut next = (**ls).clone();
                next.taffy.display = desired;
                let _ = self.tree.set_layout_style(btn, Arc::new(next));
            }
        }

        if let Some(cnode) = counter_node
            && let Some((cur, max)) = count_info
            && self.tree.is_alive(cnode)
        {
            let label = format_smolstr!("{cur}/{max}");
            if self.texts.set_plain(cnode, label) {
                self.tree
                    .mark_dirty(cnode, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
            }
        }
    }

    pub fn focused_editor_ime_snapshot(&self) -> Option<EditorImeSnapshot> {
        let focused = self.interaction.focus.focused()?;
        let editor = self.editors.get(&focused)?;
        let purpose = if editor.is_read_only() {
            ImeInputPurpose::Disabled
        } else if editor.is_masked() {
            ImeInputPurpose::Password
        } else if matches!(editor.input_filter(), Some(TextInputFilter::Numeric { .. })) {
            ImeInputPurpose::Numeric
        } else {
            ImeInputPurpose::Text
        };
        let target = editor.target_text_node().unwrap_or(focused);
        let geom = self.tree.geometry(target)?;
        let (sx, sy) = self.ancestor_scroll_offset(target);
        let field_rect = LogicalRect::new(
            px(geom.world_rect.origin.x.value() - sx),
            px(geom.world_rect.origin.y.value() - sy),
            geom.world_rect.size.width,
            geom.world_rect.size.height,
        );
        let caret_local = self
            .editor_layouts
            .get(&focused)
            .map(|l| editor.caret_rect(l))
            .unwrap_or_else(|| LogicalRect::new(px(0.0), px(0.0), px(1.5), px(16.0)));
        let (ex, ey) = self.editor_content_origin_offset(focused, target);
        let caret_rect = LogicalRect::new(
            px(
                (field_rect.origin.x.value() + ex + caret_local.origin.x.value()).clamp(
                    field_rect.origin.x.value(),
                    field_rect.origin.x.value() + field_rect.size.width.value(),
                ),
            ),
            px(field_rect.origin.y.value() + ey + caret_local.origin.y.value()),
            caret_local.size.width,
            caret_local.size.height,
        );
        let (sel_start, sel_end) = editor.selection().range();
        Some(EditorImeSnapshot {
            editor_id: focused.to_bits(),
            purpose,
            text: editor.text(),
            selection_start_byte: sel_start,
            selection_end_byte: sel_end,
            caret_rect,
            field_rect,
        })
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
        if !self.tree.is_alive(node) {
            return;
        }
        let owned_popups = self
            .interaction
            .popups
            .take_owned_in_subtree(&self.tree, node);
        self.interaction
            .popups
            .remove_entries_in_subtree(&self.tree, node);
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
        for (_, popup_root) in owned_popups {
            if self.tree.is_alive(popup_root) {
                self.remove_node(popup_root);
            }
        }
        self.mark_scene_dirty();
    }

    pub fn handle_input(&mut self, input: &InputKind) -> DispatchOutcome {
        let mut editor_handled = false;
        let mut editor_emit: Option<(NodeId, String)> = None;
        let ts_ms = (self.timeline.now_s() * 1000.0) as u64;

        if let InputKind::Scroll {
            position, delta, ..
        } = input
            && let Some(hit) = self.hitboxes.hit_test(*position)
            && let Some(ed_node) = self.find_multiline_editor_ancestor(hit.node)
            && let Some(layout) = self.editor_layouts.get(&ed_node).cloned()
        {
            let dy = match *delta {
                ScrollDelta::Pixels(p) => p.y.value(),
                ScrollDelta::Lines { y, .. } => y * 40.0,
            };
            let target_text = self
                .editors
                .get(&ed_node)
                .and_then(TextEditor::target_text_node)
                .unwrap_or(ed_node);
            let view_h = self
                .tree
                .geometry(target_text)
                .map_or(0.0, |g| g.local_rect.size.height.value());
            if let Some(editor) = self.editors.get_mut(&ed_node)
                && editor.scroll_vertical_by(dy, view_h, layout.height)
            {
                self.mark_scene_dirty();
                return DispatchOutcome {
                    target: Some(ed_node),
                    cursor: hit.cursor,
                    handled: true,
                    focus_changed: false,
                    scroll_changed: true,
                    hovered_changed: false,
                };
            }
        }

        if let InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            text,
            ..
        } = input
            && let Some(focused) = self.interaction.focus.focused()
            && self.editors.contains_key(&focused)
        {
            let shift = modifiers.contains(Modifiers::SHIFT);
            let word = modifiers.contains(Modifiers::CTRL);
            let cmd = modifiers.primary_command();
            let layout_opt = self.editor_layouts.get(&focused).cloned();
            let mut text_mutated = false;
            let mut caret_or_sel_moved = false;
            let mut copied_text: Option<String> = None;
            let pasted_text = if *code == KeyCode::KeyV && cmd {
                self.clipboard.get_text().ok()
            } else {
                None
            };

            if let Some(editor) = self.editors.get_mut(&focused) {
                match code {
                    KeyCode::Backspace => {
                        text_mutated = editor.backspace(word, ts_ms);
                        caret_or_sel_moved = true;
                    }
                    KeyCode::Delete => {
                        text_mutated = editor.delete_forward(word, ts_ms);
                        caret_or_sel_moved = true;
                    }
                    KeyCode::Enter if editor.is_multiline() => {
                        text_mutated = editor.insert_text("\n", ts_ms);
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
                    KeyCode::ArrowUp if editor.is_multiline() => {
                        if let Some(layout) = layout_opt.as_ref() {
                            editor.move_vertical(-1, shift, layout);
                            caret_or_sel_moved = true;
                        }
                    }
                    KeyCode::ArrowDown if editor.is_multiline() => {
                        if let Some(layout) = layout_opt.as_ref() {
                            editor.move_vertical(1, shift, layout);
                            caret_or_sel_moved = true;
                        }
                    }
                    KeyCode::Home => {
                        if cmd {
                            editor.move_home(shift);
                        } else {
                            editor.move_line_home(shift);
                        }
                        caret_or_sel_moved = true;
                    }
                    KeyCode::End => {
                        if cmd {
                            editor.move_end(shift);
                        } else {
                            editor.move_line_end(shift);
                        }
                        caret_or_sel_moved = true;
                    }
                    KeyCode::KeyA if cmd => {
                        editor.select_all();
                        caret_or_sel_moved = true;
                    }
                    KeyCode::KeyC if cmd => {
                        if !editor.is_masked() && !editor.selection().is_collapsed() {
                            copied_text = Some(editor.selected_text());
                        }
                        caret_or_sel_moved = true;
                    }
                    KeyCode::KeyX if cmd => {
                        if let Some(cut) = editor.cut_selection(ts_ms) {
                            copied_text = Some(cut);
                            text_mutated = true;
                        }
                        caret_or_sel_moved = true;
                    }
                    KeyCode::KeyV if cmd => {
                        if let Some(clip) = pasted_text.as_deref()
                            && !clip.is_empty()
                        {
                            text_mutated = editor.insert_text(clip, ts_ms);
                        }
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
                            caret_or_sel_moved = true;
                        }
                    }
                }
            }

            if let Some(copy) = copied_text {
                let _ = self.clipboard.set_text(&copy);
            }
            if text_mutated || caret_or_sel_moved {
                if text_mutated {
                    self.sync_editor_visuals(focused);
                    if let Some(ed) = self.editors.get(&focused) {
                        editor_emit = Some((focused, ed.text()));
                    }
                }
                self.caret_reset_s = self.timeline.now_s();
                self.mark_scene_dirty();
                editor_handled = true;
            }
        }

        let mut outcome = dispatch_window_input(self, input);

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
                {
                    self.capture_pointer(focused);
                    self.apply_editor_pointer_hit(
                        focused,
                        *position,
                        modifiers.contains(Modifiers::SHIFT),
                        self.interaction.last_click_count(),
                    );
                }
            }
            InputKind::PointerMove { position, .. } => {
                if let Some(focused) = self.interaction.focus.focused()
                    && self.editors.contains_key(&focused)
                    && let Some(pressed) = self.interaction.pressed_node()
                    && (pressed == focused || self.tree.is_ancestor(focused, pressed))
                    && let Some(layout) = self.editor_layouts.get(&focused).cloned()
                    && let Some(local) = self.world_to_editor_local(focused, *position)
                    && let Some(editor) = self.editors.get_mut(&focused)
                {
                    editor.pointer_hit(local, true, &layout);
                    self.caret_reset_s = self.timeline.now_s();
                    self.mark_scene_dirty();
                }
            }
            _ => {}
        }

        if editor_handled {
            outcome.handled = true;
        }
        if outcome.focus_changed {
            self.caret_reset_s = self.timeline.now_s();
            if let Some(f) = self.interaction.focus.focused()
                && let Some(ed) = self.editors.get_mut(&f)
            {
                ed.request_scroll_to_caret();
            }
        }
        if outcome.scroll_changed || outcome.focus_changed {
            self.mark_scene_dirty();
        } else if outcome.hovered_changed || outcome.handled {
            self.pacer.request_redraw();
        }

        if let InputKind::Ime(ime) = input
            && let Some(focused) = self.interaction.focus.focused()
            && self.editors.contains_key(&focused)
        {
            let prev_text = self.editors.get(&focused).map(TextEditor::text);
            let handled = self
                .editors
                .get_mut(&focused)
                .is_some_and(|ed| ed.handle_ime(ime.clone(), ts_ms));
            if handled {
                self.sync_editor_visuals(focused);
                let next_text = self.editors.get(&focused).map(TextEditor::text);
                self.caret_reset_s = self.timeline.now_s();
                self.mark_scene_dirty();
                if let Some(next) = next_text
                    && prev_text.as_deref() != Some(next.as_str())
                {
                    self.interaction.emit_editor_change(focused, &next);
                }
            }
        }

        self.reconcile_interactive_states();
        outcome
    }

    fn apply_editor_pointer_hit(
        &mut self,
        editor_node: NodeId,
        world_point: LogicalPoint,
        extend: bool,
        click_count: u8,
    ) {
        let Some(layout) = self.editor_layouts.get(&editor_node).cloned() else {
            return;
        };
        let Some(local) = self.world_to_editor_local(editor_node, world_point) else {
            return;
        };
        if let Some(editor) = self.editors.get_mut(&editor_node) {
            match click_count {
                2 => editor.select_word_at(local, &layout),
                c if c >= 3 => editor.select_line_at(local, &layout),
                _ => editor.pointer_hit(local, extend, &layout),
            }
            self.caret_reset_s = self.timeline.now_s();
            self.mark_scene_dirty();
        }
    }

    fn find_multiline_editor_ancestor(&self, start: NodeId) -> Option<NodeId> {
        let mut cur = Some(start);
        let mut guard = 0usize;
        while let Some(node) = cur {
            guard += 1;
            if guard > 4096 {
                break;
            }
            if let Some(ed) = self.editors.get(&node)
                && ed.is_multiline()
            {
                return Some(node);
            }
            cur = self.tree.parent(node);
        }
        None
    }

    fn ancestor_scroll_offset(&self, node: NodeId) -> (f32, f32) {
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
        (sx, sy)
    }

    fn editor_content_origin_offset(&self, editor_node: NodeId, text_node: NodeId) -> (f32, f32) {
        let Some(editor) = self.editors.get(&editor_node) else {
            return (0.0, 0.0);
        };
        if editor.is_multiline() {
            return (0.0, -editor.scroll_offset().y.value());
        }
        let box_h = self
            .tree
            .geometry(text_node)
            .map_or(0.0, |g| g.local_rect.size.height.value());
        let default_line_h = self
            .texts
            .get(text_node)
            .and_then(|c| c.style_override.as_ref())
            .map_or(16.8, |s| {
                (s.font_size.value() * s.line_height).max(s.font_size.value() + 2.0)
            });
        let content_h = self
            .editor_layouts
            .get(&editor_node)
            .and_then(|l| l.lines.first())
            .map_or(default_line_h, |l| (l.bottom - l.top).max(1.0));
        let y_off = ((box_h - content_h) * 0.5).max(0.0);
        (-editor.scroll_offset().x.value(), y_off)
    }

    fn world_to_editor_local(
        &self,
        editor_node: NodeId,
        world_point: LogicalPoint,
    ) -> Option<LogicalPoint> {
        let text_node = self
            .editors
            .get(&editor_node)
            .and_then(TextEditor::target_text_node)
            .unwrap_or(editor_node);
        let geom = self.tree.geometry(text_node)?;
        let (sx, sy) = self.ancestor_scroll_offset(text_node);
        let (ex, ey) = self.editor_content_origin_offset(editor_node, text_node);
        Some(LogicalPoint::new(
            px(world_point.x.value() - (geom.world_rect.origin.x.value() - sx) - ex),
            px(world_point.y.value() - (geom.world_rect.origin.y.value() - sy) - ey),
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
        let captured_node = self.interaction.pointer_capture();

        for node in nodes {
            if !self.tree.is_alive(node) {
                self.state_styles.remove(&node);
                self.applied_states.remove(&node);
                continue;
            }
            let (match_within, state_source) = self
                .state_styles
                .get(&node)
                .map_or((false, None), |s| (s.match_focus_within, s.state_source));
            let source = state_source
                .filter(|&s| self.tree.is_alive(s))
                .unwrap_or(node);
            let disabled = self
                .tree
                .inherited_style(source)
                .is_some_and(|s| !s.enabled);
            let focused = !disabled
                && focused_node.is_some_and(|f| {
                    f == source || (match_within && self.tree.is_ancestor(source, f))
                });
            let focus_visible = focused && focus_visible_global;
            let hovered = !disabled && self.interaction.is_hovered(source);
            let pressed = !disabled
                && pressed_node.is_some_and(|p| p == source || self.tree.is_ancestor(source, p))
                && (hovered || captured_node == Some(source));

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
            let prev_target = resolve_state_target(&style, prev_key);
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
                .or_else(|| vis.map(|v| v.rim.map_or(v.border.color, |r| r.bottom_hairline)))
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
            if any_scale && target.scale.unwrap_or(1.0) != prev_target.scale.unwrap_or(1.0) {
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
                .is_none_or(|ls| ls.taffy.display == Display::None)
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
                editors: &mut self.editors,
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
        let dpr = self.scale.value().max(1.0);
        let updates: Vec<(NodeId, LogicalPoint)> = self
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
            let parent_origin = self
                .tree
                .parent(node)
                .and_then(|p| self.tree.geometry(p))
                .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
            let local_origin = LogicalPoint::new(
                px(origin.x.value() - parent_origin.x.value()),
                px(origin.y.value() - parent_origin.y.value()),
            );
            self.tree.set_layout_inset_silent(node, local_origin);
            self.layout.set_node_location_px(
                node,
                (local_origin.x.value() * dpr).round(),
                (local_origin.y.value() * dpr).round(),
            );
            if let Some(mut geom) = self.tree.geometry(node) {
                let dx_px = (origin.x.value() * dpr).round() - geom.physical_rect.origin.x.value();
                let dy_px = (origin.y.value() * dpr).round() - geom.physical_rect.origin.y.value();
                if dx_px.abs() > 0.5 || dy_px.abs() > 0.5 {
                    shift_node_geometry(&mut geom, dx_px, dy_px, dpr);
                    self.tree.set_geometry(node, geom);
                    offset_descendants(&mut self.tree, node, dx_px, dy_px, dpr);
                }
            }
        }
    }
}

fn shift_node_geometry(geom: &mut crate::tree::LayoutGeometry, dx_px: f32, dy_px: f32, dpr: f32) {
    let nx = geom.physical_rect.origin.x.value() + dx_px;
    let ny = geom.physical_rect.origin.y.value() + dy_px;
    geom.physical_rect.origin.x = crate::math::phys(nx);
    geom.physical_rect.origin.y = crate::math::phys(ny);
    let idx = dx_px.round() as i32;
    let idy = dy_px.round() as i32;
    geom.device_rect.x0 = crate::math::dp(geom.device_rect.x0.0 + idx);
    geom.device_rect.y0 = crate::math::dp(geom.device_rect.y0.0 + idy);
    geom.device_rect.x1 = crate::math::dp(geom.device_rect.x1.0 + idx);
    geom.device_rect.y1 = crate::math::dp(geom.device_rect.y1.0 + idy);
    geom.world_rect.origin.x = px(nx / dpr);
    geom.world_rect.origin.y = px(ny / dpr);
}

fn resolve_state_target(style: &NodeStateStyle, key: NodeInteractiveKey) -> StateStyleTarget {
    let mut target = style.rest;
    if key.hovered
        && let Some(h) = style.hover
    {
        target = target.overlay(h);
    }
    if key.focused
        && let Some(f) = style.focused
    {
        target = target.overlay(f);
    }
    if key.pressed
        && let Some(p) = style.pressed
    {
        target = target.overlay(p);
    }
    target
}

fn offset_descendants(tree: &mut DomTree, root: NodeId, dx_px: f32, dy_px: f32, dpr: f32) {
    let mut stack = Vec::new();
    let mut c = tree.first_child(root);
    while let Some(child) = c {
        stack.push(child);
        c = tree.next_sibling(child);
    }
    while let Some(node) = stack.pop() {
        if let Some(mut g) = tree.geometry(node) {
            shift_node_geometry(&mut g, dx_px, dy_px, dpr);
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
    text: SmolStr,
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
