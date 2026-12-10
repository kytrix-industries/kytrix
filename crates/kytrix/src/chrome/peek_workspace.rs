use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{Locale, Translate};
use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    animation::Easing,
    app::Window,
    color::Color,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    style::{Clip, Cursor, InheritValue, InheritedPatch, LayoutStyle, ShadowStyle, VisualStyle},
    text::{TextOverflow, TextWrap},
    tree::{FocusPolicy, NodeId},
};
use ui_kit::{
    controls::{Badge, BadgeTone, Button, ButtonTone, IconButton, ScrollArea, TextInput},
    kit::{Icon, IconName, Separator, UiContext, wire_click_handler},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
};
use widget::{
    persistence::{WorkspaceEntry, WorkspaceId, WorkspaceNameError, validate_workspace_name},
    status::clear_children,
};

use crate::settings::search::SettingsPageId;

pub const PEEK_OPEN_DURATION_S: f64 = 0.24;
pub const PEEK_CLOSE_DURATION_S: f64 = 0.19;
pub const PEEK_HOVER_OPEN_DELAY_S: f64 = 0.10;
pub const PEEK_HOVER_CLOSE_DELAY_S: f64 = 0.22;
pub const STRIP_WIDTH: f32 = 5.0;
pub const STRIP_HEIGHT: f32 = 112.0;
pub const PANEL_WIDTH: f32 = 248.0;

const HOTZONE_WIDTH: f32 = 14.0;
const HOTZONE_Z_INDEX: i32 = 160;
const MORPH_Z_INDEX: i32 = 165;
const STRIP_RADIUS: f32 = 3.0;
const PANEL_RADIUS: f32 = 5.0;
const EASE_EXPAND: Easing = Easing::CubicBezier(0.05, 0.70, 0.10, 1.0);
const EASE_COLLAPSE: Easing = Easing::CubicBezier(0.30, 0.0, 0.80, 0.15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PeekPhase {
    Collapsed,
    Expanding,
    Expanded,
    Collapsing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeekWorkspaceSnapshot {
    pub phase: PeekPhase,
    pub progress: f32,
    pub pinned: bool,
    pub morph_rect: LogicalRect,
    pub strip_opacity: f32,
    pub panel_opacity: f32,
    pub workspace_count: usize,
    pub active_id: Option<WorkspaceId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeekWorkspaceAction {
    SwitchWorkspace(WorkspaceId),
    AddWorkspace(SmolStr),
    RenameWorkspace(WorkspaceId, SmolStr),
    DeleteWorkspace(WorkspaceId),
    OpenSettings(SettingsPageId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeekAccountSummary {
    pub signed_in: bool,
    pub short_address: Option<SmolStr>,
    pub plan_label: Option<SmolStr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InlineForm {
    None,
    Add,
    Rename(WorkspaceId),
    DeleteConfirm(WorkspaceId),
}

enum InternalEvent {
    HotzoneEnter,
    HotzoneLeave,
    PanelEnter,
    PanelLeave,
    ClickOpen,
    TogglePin,
    BeginAdd,
    BeginRename(WorkspaceId, SmolStr),
    BeginDelete(WorkspaceId),
    SubmitForm,
    CancelForm,
    ConfirmDelete(WorkspaceId),
    Switch(WorkspaceId),
    OpenSettings(SettingsPageId),
}

#[derive(Clone, PartialEq, Eq)]
struct PanelSignature {
    theme: ThemeConfig,
    locale: Locale,
    entries: Vec<(WorkspaceId, SmolStr)>,
    active_id: Option<WorkspaceId>,
    pinned: bool,
    account: PeekAccountSummary,
    form_mode: InlineForm,
    form_error: Option<SmolStr>,
}

#[derive(Clone, PartialEq, Eq)]
struct StripSignature {
    theme: ThemeConfig,
    ids: Vec<WorkspaceId>,
    active_id: Option<WorkspaceId>,
}

#[derive(Clone, Copy, PartialEq)]
struct FrameStyleState {
    morph_rect: LogicalRect,
    panel_height: f32,
    radius: f32,
    strip_opacity: f32,
    panel_opacity: f32,
    theme: ThemeConfig,
}

pub struct PeekWorkspaceOverlay {
    morph_container: NodeId,
    strip_layer: NodeId,
    panel_layer: NodeId,
    phase: PeekPhase,
    progress: f32,
    pinned: bool,
    pointer_inside: bool,
    hotzone_hovered: bool,
    panel_hovered: bool,
    hover_open_timer: Option<f64>,
    hover_close_timer: Option<f64>,
    morph_rect: LogicalRect,
    strip_opacity: f32,
    panel_opacity: f32,
    workspace_count: usize,
    active_id: Option<WorkspaceId>,
    form_mode: InlineForm,
    form_draft: SmolStr,
    form_error: Option<SmolStr>,
    form_text_node: Option<NodeId>,
    form_placeholder_active: bool,
    pending_focus_input: bool,
    last_panel_sig: Option<PanelSignature>,
    last_strip_sig: Option<StripSignature>,
    last_frame_style: Option<FrameStyleState>,
    internal_events: Rc<RefCell<Vec<InternalEvent>>>,
    actions: Rc<RefCell<Vec<PeekWorkspaceAction>>>,
}

impl PeekWorkspaceOverlay {
    pub fn mount(window: &mut Window, stage_root: NodeId, theme: &Arc<Theme>) -> Self {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let internal_events: Rc<RefCell<Vec<InternalEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let actions: Rc<RefCell<Vec<PeekWorkspaceAction>>> = Rc::new(RefCell::new(Vec::new()));

        let hotzone = ctx.mount_box(
            stage_root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(HOTZONE_WIDTH))
                .height_percent(1.0),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_z_index(hotzone, HOTZONE_Z_INDEX);
        ctx.set_cursor(hotzone, Cursor::Pointer);

        let ev_hz = Rc::clone(&internal_events);
        ctx.window
            .interaction
            .on_event(hotzone, EventPhase::Target, move |ev| match ev.event {
                RoutedEvent::PointerEnter { .. } => {
                    ev_hz.borrow_mut().push(InternalEvent::HotzoneEnter);
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    ev_hz.borrow_mut().push(InternalEvent::HotzoneLeave);
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } => {
                    ev_hz.borrow_mut().push(InternalEvent::ClickOpen);
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });

        let initial_rect = LogicalRect::new(px(4.0), px(120.0), px(STRIP_WIDTH), px(STRIP_HEIGHT));
        let mut morph_layout = LayoutStyle::default()
            .absolute()
            .inset_xy(initial_rect.origin.x, initial_rect.origin.y)
            .size(initial_rect.size.width, initial_rect.size.height);
        morph_layout.clip = Clip::Rounded(CornerRadii::all(px(STRIP_RADIUS)));
        let morph_visual = theme
            .surface_visual(SurfaceRole::GlassOverlay)
            .with_radius(px(STRIP_RADIUS));
        let morph_container = ctx.mount_box(stage_root, morph_layout, morph_visual);
        ctx.set_z_index(morph_container, MORPH_Z_INDEX);

        let ev_morph = Rc::clone(&internal_events);
        ctx.window
            .interaction
            .on_event(morph_container, EventPhase::Target, move |ev| {
                match ev.event {
                    RoutedEvent::PointerEnter { .. } => {
                        ev_morph.borrow_mut().push(InternalEvent::PanelEnter);
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        ev_morph.borrow_mut().push(InternalEvent::PanelLeave);
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    } => {
                        ev_morph.borrow_mut().push(InternalEvent::ClickOpen);
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let strip_layer = ctx.mount_box(
            morph_container,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(STRIP_WIDTH), px(STRIP_HEIGHT))
                .column()
                .align_center()
                .justify_center()
                .gap(px(0.0), px(4.0)),
            VisualStyle::default().with_opacity(1.0),
        );
        set_subtree_pointer_events(ctx.window, strip_layer, false);

        let panel_layer = ctx.mount_box(
            morph_container,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(PANEL_WIDTH), px(200.0))
                .overflow_hidden()
                .display_none(),
            VisualStyle::default().with_opacity(0.0),
        );
        set_subtree_pointer_events(ctx.window, panel_layer, false);

        Self {
            morph_container,
            strip_layer,
            panel_layer,
            phase: PeekPhase::Collapsed,
            progress: 0.0,
            pinned: false,
            pointer_inside: false,
            hotzone_hovered: false,
            panel_hovered: false,
            hover_open_timer: None,
            hover_close_timer: None,
            morph_rect: initial_rect,
            strip_opacity: 1.0,
            panel_opacity: 0.0,
            workspace_count: 0,
            active_id: None,
            form_mode: InlineForm::None,
            form_draft: SmolStr::new_static(""),
            form_error: None,
            form_text_node: None,
            form_placeholder_active: true,
            pending_focus_input: false,
            last_panel_sig: None,
            last_strip_sig: None,
            last_frame_style: None,
            internal_events,
            actions,
        }
    }

    pub fn hover_enter(&mut self) {
        self.pointer_inside = true;
        self.hover_close_timer = None;
        match self.phase {
            PeekPhase::Collapsed => {
                if self.hover_open_timer.is_none() {
                    self.hover_open_timer = Some(PEEK_HOVER_OPEN_DELAY_S);
                }
            }
            PeekPhase::Collapsing => {
                self.hover_open_timer = None;
                self.phase = PeekPhase::Expanding;
            }
            PeekPhase::Expanding | PeekPhase::Expanded => {}
        }
    }

    pub fn hover_leave(&mut self) {
        self.pointer_inside = false;
        self.hover_open_timer = None;
        if self.pinned || self.is_locked_by_form() {
            return;
        }
        if matches!(self.phase, PeekPhase::Expanded | PeekPhase::Expanding)
            && self.hover_close_timer.is_none()
        {
            self.hover_close_timer = Some(PEEK_HOVER_CLOSE_DELAY_S);
        }
    }

    pub fn open_immediate(&mut self) {
        self.hover_open_timer = None;
        self.hover_close_timer = None;
        if matches!(self.phase, PeekPhase::Collapsed | PeekPhase::Collapsing) {
            self.phase = PeekPhase::Expanding;
        }
    }

    pub fn close_immediate(&mut self) {
        self.hover_open_timer = None;
        self.hover_close_timer = None;
        self.pinned = false;
        self.clear_form();
        if matches!(self.phase, PeekPhase::Expanded | PeekPhase::Expanding) {
            self.phase = PeekPhase::Collapsing;
        }
    }

    pub fn toggle(&mut self) {
        match self.phase {
            PeekPhase::Collapsed | PeekPhase::Collapsing => self.open_immediate(),
            PeekPhase::Expanded | PeekPhase::Expanding => self.close_immediate(),
        }
    }

    pub fn toggle_pin(&mut self) {
        self.pinned = !self.pinned;
        if self.pinned {
            self.open_immediate();
        } else if !self.pointer_inside
            && !self.is_locked_by_form()
            && matches!(self.phase, PeekPhase::Expanded | PeekPhase::Expanding)
        {
            self.hover_close_timer = Some(PEEK_HOVER_CLOSE_DELAY_S);
        }
    }

    pub fn begin_add_dialog(&mut self) {
        self.form_mode = InlineForm::Add;
        self.form_draft = SmolStr::new_static("");
        self.form_error = None;
        self.pending_focus_input = true;
        self.open_immediate();
    }

    pub fn begin_rename_dialog(&mut self, id: WorkspaceId, current_name: impl Into<SmolStr>) {
        self.form_mode = InlineForm::Rename(id);
        self.form_draft = current_name.into();
        self.form_error = None;
        self.pending_focus_input = true;
        self.open_immediate();
    }

    pub fn begin_delete_confirm(&mut self, id: WorkspaceId) {
        self.form_mode = InlineForm::DeleteConfirm(id);
        self.form_error = None;
        self.form_text_node = None;
        self.pending_focus_input = false;
        self.open_immediate();
    }

    pub fn tick(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        input: PeekTickInput<'_>,
    ) -> bool {
        let PeekTickInput {
            stage_size,
            dt_s,
            entries,
            active_id,
            account,
            tr,
        } = input;
        self.sync_form_editor(window, theme, tr);
        self.drain_internal_events(window, entries, tr);

        self.workspace_count = entries.len();
        self.active_id = active_id.cloned();

        let stale_form = match &self.form_mode {
            InlineForm::Rename(id) => !entries.iter().any(|e| &e.id == id),
            InlineForm::DeleteConfirm(id) => {
                entries.len() <= 1 || !entries.iter().any(|e| &e.id == id)
            }
            InlineForm::None | InlineForm::Add => false,
        };
        if stale_form {
            self.clear_form();
        }

        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s
        } else {
            0.0
        };
        let mut anim_dt = dt;

        if let Some(remaining) = self.hover_open_timer {
            let next = remaining - dt;
            if next <= 0.0 {
                self.hover_open_timer = None;
                anim_dt = (-next).max(0.0);
                if matches!(self.phase, PeekPhase::Collapsed | PeekPhase::Collapsing) {
                    self.phase = PeekPhase::Expanding;
                }
            } else {
                self.hover_open_timer = Some(next);
            }
        }

        if let Some(remaining) = self.hover_close_timer {
            if self.pinned || self.is_locked_by_form() || self.pointer_inside {
                self.hover_close_timer = None;
            } else {
                let next = remaining - dt;
                if next <= 0.0 {
                    self.hover_close_timer = None;
                    anim_dt = (-next).max(0.0);
                    if matches!(self.phase, PeekPhase::Expanded | PeekPhase::Expanding) {
                        self.phase = PeekPhase::Collapsing;
                    }
                } else {
                    self.hover_close_timer = Some(next);
                }
            }
        }

        match self.phase {
            PeekPhase::Expanding => {
                if theme.config.reduce_motion {
                    self.progress = 1.0;
                    self.phase = PeekPhase::Expanded;
                } else {
                    self.progress =
                        (self.progress + (anim_dt / PEEK_OPEN_DURATION_S) as f32).clamp(0.0, 1.0);
                    if self.progress >= 1.0 {
                        self.progress = 1.0;
                        self.phase = PeekPhase::Expanded;
                    }
                }
            }
            PeekPhase::Collapsing => {
                if theme.config.reduce_motion {
                    self.progress = 0.0;
                    self.phase = PeekPhase::Collapsed;
                } else {
                    self.progress =
                        (self.progress - (anim_dt / PEEK_CLOSE_DURATION_S) as f32).clamp(0.0, 1.0);
                    if self.progress <= 0.0 {
                        self.progress = 0.0;
                        self.phase = PeekPhase::Collapsed;
                    }
                }
            }
            PeekPhase::Collapsed => {
                self.progress = 0.0;
            }
            PeekPhase::Expanded => {
                self.progress = 1.0;
            }
        }

        let stage_h = stage_size.height.value().max(0.0);
        let strip_y = ((stage_h - STRIP_HEIGHT) * 0.5).max(4.0);
        let strip_rect = LogicalRect::new(px(4.0), px(strip_y), px(STRIP_WIDTH), px(STRIP_HEIGHT));
        let panel_h = (stage_h - 16.0).max(200.0);
        let panel_rect = LogicalRect::new(px(8.0), px(8.0), px(PANEL_WIDTH), px(panel_h));

        let eased = match self.phase {
            PeekPhase::Expanding | PeekPhase::Expanded => EASE_EXPAND.eval(self.progress),
            PeekPhase::Collapsing | PeekPhase::Collapsed => {
                1.0 - EASE_COLLAPSE.eval(1.0 - self.progress)
            }
        };

        self.morph_rect = lerp_rect(strip_rect, panel_rect, eased);
        let radius = STRIP_RADIUS + (PANEL_RADIUS - STRIP_RADIUS) * eased;
        self.strip_opacity = (1.0 - self.progress / 0.28).clamp(0.0, 1.0);
        self.panel_opacity = ((self.progress - 0.22) / (0.85 - 0.22)).clamp(0.0, 1.0);

        let strip_sig = StripSignature {
            theme: theme.config,
            ids: entries.iter().map(|e| e.id.clone()).collect(),
            active_id: active_id.cloned(),
        };
        if self.last_strip_sig.as_ref() != Some(&strip_sig) {
            self.rebuild_strip(window, theme, entries, active_id);
            self.last_strip_sig = Some(strip_sig);
        }

        let panel_sig = PanelSignature {
            theme: theme.config,
            locale: tr.locale(),
            entries: entries
                .iter()
                .map(|e| (e.id.clone(), e.name.clone()))
                .collect(),
            active_id: active_id.cloned(),
            pinned: self.pinned,
            account: account.clone(),
            form_mode: self.form_mode.clone(),
            form_error: self.form_error.clone(),
        };
        if self.last_panel_sig.as_ref() != Some(&panel_sig) {
            self.rebuild_panel(window, theme, entries, active_id, account, tr);
            self.last_panel_sig = Some(panel_sig);
        }

        let frame_style = FrameStyleState {
            morph_rect: self.morph_rect,
            panel_height: panel_h,
            radius,
            strip_opacity: self.strip_opacity,
            panel_opacity: self.panel_opacity,
            theme: theme.config,
        };
        if self.last_frame_style != Some(frame_style) {
            self.apply_frame_styles(window, theme, frame_style);
            self.last_frame_style = Some(frame_style);
        }

        if self.pending_focus_input
            && self.panel_opacity >= 0.5
            && let Some(text_node) = self.form_text_node
        {
            window
                .interaction
                .focus
                .focus(&window.tree, text_node, false);
            self.pending_focus_input = false;
        }

        matches!(self.phase, PeekPhase::Expanding | PeekPhase::Collapsing)
            || self.hover_open_timer.is_some()
            || self.hover_close_timer.is_some()
    }

    pub fn snapshot(&self) -> PeekWorkspaceSnapshot {
        PeekWorkspaceSnapshot {
            phase: self.phase,
            progress: self.progress,
            pinned: self.pinned,
            morph_rect: self.morph_rect,
            strip_opacity: self.strip_opacity,
            panel_opacity: self.panel_opacity,
            workspace_count: self.workspace_count,
            active_id: self.active_id.clone(),
        }
    }

    pub fn drain_actions(&self) -> Vec<PeekWorkspaceAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    fn is_locked_by_form(&self) -> bool {
        !matches!(self.form_mode, InlineForm::None)
    }

    fn clear_form(&mut self) {
        self.form_mode = InlineForm::None;
        self.form_draft = SmolStr::new_static("");
        self.form_error = None;
        self.form_text_node = None;
        self.form_placeholder_active = true;
        self.pending_focus_input = false;
    }

    fn sync_form_editor(&mut self, window: &mut Window, theme: &Theme, tr: &Translate) {
        let Some(text_node) = self.form_text_node else {
            return;
        };
        let Some(editor) = window.editors.get(&text_node) else {
            return;
        };
        let live = SmolStr::new(editor.text());
        if live.is_empty() && !self.form_placeholder_active {
            let ph = tr.text("shell.workspace.name_placeholder");
            let mut content = window.texts.get(text_node).cloned().unwrap_or_default();
            content.text = ph;
            content.spans.clear();
            content.style_override =
                Some(theme.text_style(TextRole::Body, theme.palette.text_muted));
            content.version = content.version.wrapping_add(1);
            window.texts.set(text_node, content);
            window.mark_scene_dirty();
            self.form_placeholder_active = true;
        } else if !live.is_empty() && self.form_placeholder_active {
            let mut content = window.texts.get(text_node).cloned().unwrap_or_default();
            content.text = live.clone();
            content.style_override =
                Some(theme.text_style(TextRole::Body, theme.palette.text_primary));
            content.version = content.version.wrapping_add(1);
            window.texts.set(text_node, content);
            window.mark_scene_dirty();
            self.form_placeholder_active = false;
        }
        self.form_draft = live;
    }

    fn drain_internal_events(
        &mut self,
        window: &Window,
        entries: &[WorkspaceEntry],
        tr: &Translate,
    ) {
        let events = std::mem::take(&mut *self.internal_events.borrow_mut());
        let was_hovering = self.hotzone_hovered || self.panel_hovered;
        let mut hover_touched = false;
        for ev in events {
            match ev {
                InternalEvent::HotzoneEnter => {
                    self.hotzone_hovered = true;
                    hover_touched = true;
                }
                InternalEvent::HotzoneLeave => {
                    self.hotzone_hovered = false;
                    hover_touched = true;
                }
                InternalEvent::PanelEnter => {
                    self.panel_hovered = true;
                    hover_touched = true;
                }
                InternalEvent::PanelLeave => {
                    self.panel_hovered = false;
                    hover_touched = true;
                }
                InternalEvent::ClickOpen => {
                    if matches!(self.phase, PeekPhase::Collapsed | PeekPhase::Collapsing) {
                        self.open_immediate();
                    }
                }
                InternalEvent::TogglePin => {
                    self.toggle_pin();
                }
                InternalEvent::BeginAdd => {
                    self.begin_add_dialog();
                }
                InternalEvent::BeginRename(id, name) => {
                    self.begin_rename_dialog(id, name);
                }
                InternalEvent::BeginDelete(id) => {
                    if entries.len() > 1 {
                        self.begin_delete_confirm(id);
                    }
                }
                InternalEvent::CancelForm => {
                    self.clear_form();
                    if !self.pinned && !self.pointer_inside {
                        self.hover_close_timer = Some(PEEK_HOVER_CLOSE_DELAY_S);
                    }
                }
                InternalEvent::SubmitForm => {
                    self.submit_form(window, entries, tr);
                }
                InternalEvent::ConfirmDelete(id) => {
                    if entries.len() > 1 {
                        self.actions
                            .borrow_mut()
                            .push(PeekWorkspaceAction::DeleteWorkspace(id));
                    }
                    self.clear_form();
                }
                InternalEvent::Switch(id) => {
                    self.actions
                        .borrow_mut()
                        .push(PeekWorkspaceAction::SwitchWorkspace(id));
                }
                InternalEvent::OpenSettings(page) => {
                    self.actions
                        .borrow_mut()
                        .push(PeekWorkspaceAction::OpenSettings(page));
                    if !self.pinned {
                        self.close_immediate();
                    }
                }
            }
        }
        if hover_touched {
            let now_hovering = self.hotzone_hovered || self.panel_hovered;
            if !was_hovering && now_hovering {
                self.hover_enter();
            } else if was_hovering && !now_hovering {
                self.hover_leave();
            }
        }
    }

    fn submit_form(&mut self, window: &Window, entries: &[WorkspaceEntry], tr: &Translate) {
        if let Some(live) = self
            .form_text_node
            .and_then(|n| window.editors.get(&n))
            .map(|e| SmolStr::new(e.text()))
        {
            self.form_draft = live;
        }

        let validated = match validate_workspace_name(self.form_draft.as_str()) {
            Ok(name) => name,
            Err(WorkspaceNameError::Empty) => {
                self.form_error = Some(tr.text("shell.workspace.empty_name"));
                self.pending_focus_input = true;
                return;
            }
            Err(WorkspaceNameError::TooLong) => {
                self.form_error = Some(match tr.locale() {
                    Locale::En => SmolStr::new_static("Workspace name is too long"),
                    Locale::ZhCn => SmolStr::new_static("工作区名称过长"),
                });
                self.pending_focus_input = true;
                return;
            }
            Err(WorkspaceNameError::Taken) => {
                self.form_error = Some(tr.text("shell.workspace.duplicate_name"));
                self.pending_focus_input = true;
                return;
            }
        };

        let excluding_id = match &self.form_mode {
            InlineForm::Rename(id) => Some(id),
            _ => None,
        };
        let is_duplicate = entries.iter().any(|entry| {
            excluding_id.is_none_or(|ex| ex != &entry.id)
                && entry.name.trim().eq_ignore_ascii_case(validated.as_str())
        });
        if is_duplicate {
            self.form_error = Some(tr.text("shell.workspace.duplicate_name"));
            self.pending_focus_input = true;
            return;
        }

        match self.form_mode.clone() {
            InlineForm::Add => {
                self.actions
                    .borrow_mut()
                    .push(PeekWorkspaceAction::AddWorkspace(validated));
                self.clear_form();
            }
            InlineForm::Rename(id) => {
                self.actions
                    .borrow_mut()
                    .push(PeekWorkspaceAction::RenameWorkspace(id, validated));
                self.clear_form();
            }
            InlineForm::None | InlineForm::DeleteConfirm(_) => {}
        }
    }

    fn apply_frame_styles(&self, window: &mut Window, theme: &Theme, state: FrameStyleState) {
        let mut morph_layout = LayoutStyle::default()
            .absolute()
            .inset_xy(state.morph_rect.origin.x, state.morph_rect.origin.y)
            .size(state.morph_rect.size.width, state.morph_rect.size.height);
        morph_layout.clip = Clip::Rounded(CornerRadii::all(px(state.radius)));
        let _ = window
            .tree
            .set_layout_style(self.morph_container, Arc::new(morph_layout));
        let morph_visual = theme
            .surface_visual(SurfaceRole::GlassOverlay)
            .with_radius(px(state.radius));
        let _ = window
            .tree
            .set_visual_style(self.morph_container, Arc::new(morph_visual));

        let strip_layout = if state.strip_opacity <= 0.001 {
            LayoutStyle::default().display_none()
        } else {
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(STRIP_WIDTH), px(STRIP_HEIGHT))
                .column()
                .align_center()
                .justify_center()
                .gap(px(0.0), px(4.0))
        };
        let _ = window
            .tree
            .set_layout_style(self.strip_layer, Arc::new(strip_layout));
        let _ = window.tree.set_visual_style(
            self.strip_layer,
            Arc::new(VisualStyle::default().with_opacity(state.strip_opacity)),
        );

        let panel_layout = if state.panel_opacity <= 0.001 {
            LayoutStyle::default().display_none()
        } else {
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(PANEL_WIDTH), px(state.panel_height))
                .overflow_hidden()
        };
        let _ = window
            .tree
            .set_layout_style(self.panel_layer, Arc::new(panel_layout));
        let _ = window.tree.set_visual_style(
            self.panel_layer,
            Arc::new(VisualStyle::default().with_opacity(state.panel_opacity)),
        );
        set_subtree_pointer_events(window, self.panel_layer, state.panel_opacity >= 0.5);
        window.mark_scene_dirty();
    }

    fn rebuild_strip(
        &self,
        window: &mut Window,
        theme: &Arc<Theme>,
        entries: &[WorkspaceEntry],
        active_id: Option<&WorkspaceId>,
    ) {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        clear_children(&mut ctx, self.strip_layer);
        let p = theme.palette;

        if entries.is_empty() {
            ctx.mount_box(
                self.strip_layer,
                LayoutStyle::default().size(px(3.0), px(22.0)),
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(px(1.5)),
            );
            return;
        }

        for entry in entries.iter().take(9) {
            let is_active = active_id.is_some_and(|aid| aid == &entry.id);
            let (height, visual) = if is_active {
                (
                    px(22.0),
                    VisualStyle::default()
                        .with_background(p.accent)
                        .with_radius(px(1.5))
                        .with_shadow(ShadowStyle {
                            offset: LogicalPoint::ZERO,
                            blur: px(6.0),
                            spread: px(0.0),
                            color: p.accent.with_opacity(0.65),
                        }),
                )
            } else {
                (
                    px(6.0),
                    VisualStyle::default()
                        .with_background(p.text_muted.with_opacity(0.55))
                        .with_radius(px(1.5)),
                )
            };
            ctx.mount_box(
                self.strip_layer,
                LayoutStyle::default().size(px(3.0), height),
                visual,
            );
        }
    }

    fn rebuild_panel(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        entries: &[WorkspaceEntry],
        active_id: Option<&WorkspaceId>,
        account: &PeekAccountSummary,
        tr: &Translate,
    ) {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        clear_children(&mut ctx, self.panel_layer);
        self.form_text_node = None;

        let p = theme.palette;
        let root = ctx.mount_box(
            self.panel_layer,
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );

        let header = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let header_left = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            header_left,
            tr.text("shell.workspace.title"),
            TextRole::PanelTitle,
            p.text_primary,
            LayoutStyle::default(),
        );
        Badge::new(format_smolstr!("{}", entries.len()))
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx, header_left);

        let header_right = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(2.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let ev_add = Rc::clone(&self.internal_events);
        IconButton::new(IconName::Plus, tr.text("shell.workspace.add"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(&mut ctx, header_right, move || {
                ev_add.borrow_mut().push(InternalEvent::BeginAdd);
            });
        let ev_pin = Rc::clone(&self.internal_events);
        let pin_label = if self.pinned {
            tr.text("shell.workspace.unpin")
        } else {
            tr.text("shell.workspace.pin")
        };
        IconButton::new(IconName::Pin, pin_label)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .active(self.pinned)
            .mount_with(&mut ctx, header_right, move || {
                ev_pin.borrow_mut().push(InternalEvent::TogglePin);
            });

        match self.form_mode.clone() {
            InlineForm::None => {}
            InlineForm::Add | InlineForm::Rename(_) => {
                self.mount_inline_name_form(&mut ctx, root, theme, tr);
            }
            InlineForm::DeleteConfirm(target_id) => {
                let ws_name = entries
                    .iter()
                    .find(|e| e.id == target_id)
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| SmolStr::new_static(""));
                self.mount_delete_confirm_banner(&mut ctx, root, theme, target_id, &ws_name, tr);
            }
        }

        let (_, list_viewport) = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0)),
            )
            .mount(&mut ctx, root);

        let list_content = ctx.mount_box(
            list_viewport,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(3.0)),
            VisualStyle::default(),
        );

        let allow_delete = entries.len() > 1;
        for (idx, entry) in entries.iter().enumerate() {
            let is_active = active_id.is_some_and(|aid| aid == &entry.id);
            mount_workspace_row(
                &mut ctx,
                list_content,
                WorkspaceRowSpec {
                    idx,
                    entry,
                    is_active,
                    allow_delete,
                },
                tr,
                &self.internal_events,
            );
        }

        ctx.mount_text(
            list_content,
            tr.text("shell.workspace.shortcut_hint"),
            TextRole::Micro,
            p.text_dim,
            LayoutStyle::default().padding(LogicalEdges::new(px(4.0), px(6.0), px(4.0), px(2.0))),
        );

        Separator::horizontal().mount(&mut ctx, root);

        let footer = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(4.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        mount_account_row(&mut ctx, footer, theme, account, tr, &self.internal_events);
        mount_settings_row(&mut ctx, footer, theme, tr, &self.internal_events);

        ctx.window.mark_scene_dirty();
    }

    fn mount_inline_name_form(
        &mut self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        theme: &Theme,
        tr: &Translate,
    ) {
        let p = theme.palette;
        let card = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(6.0))
                .flex_shrink(0.0),
            theme.surface_visual(SurfaceRole::Sunken),
        );
        let title_key = match self.form_mode {
            InlineForm::Add => "shell.workspace.add",
            _ => "shell.workspace.rename",
        };
        ctx.mount_text(
            card,
            tr.text(title_key),
            TextRole::Micro,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let placeholder = tr.text("shell.workspace.name_placeholder");
        let (_, text_node) = TextInput::new(self.form_draft.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Xs)
            .invalid(self.form_error.is_some())
            .focused(true)
            .a11y_label(placeholder)
            .mount(ctx, card);
        self.form_text_node = Some(text_node);
        self.form_placeholder_active = self.form_draft.is_empty();

        let ev_key = Rc::clone(&self.internal_events);
        ctx.window
            .interaction
            .on_event(text_node, EventPhase::Target, move |ev| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event {
                    match key {
                        KeyCode::Enter => {
                            ev_key.borrow_mut().push(InternalEvent::SubmitForm);
                            return Propagation::Stop;
                        }
                        KeyCode::Escape => {
                            ev_key.borrow_mut().push(InternalEvent::CancelForm);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        if let Some(err) = &self.form_error {
            ctx.mount_text(
                card,
                err.clone(),
                TextRole::Micro,
                p.danger,
                LayoutStyle::default().width_percent(1.0),
            );
        }

        let btn_row = ctx.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let ev_cancel = Rc::clone(&self.internal_events);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, btn_row, move || {
                ev_cancel.borrow_mut().push(InternalEvent::CancelForm);
            });
        let ev_submit = Rc::clone(&self.internal_events);
        Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, btn_row, move || {
                ev_submit.borrow_mut().push(InternalEvent::SubmitForm);
            });
    }

    fn mount_delete_confirm_banner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        theme: &Theme,
        target_id: WorkspaceId,
        ws_name: &SmolStr,
        tr: &Translate,
    ) {
        let p = theme.palette;
        let banner = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.danger_soft)
                .with_border(px(1.0), p.danger.with_opacity(0.38))
                .with_radius(theme.radius.control),
        );
        let msg = tr.format("shell.workspace.delete_confirm", &[("name", ws_name)]);
        ctx.mount_text(
            banner,
            msg,
            TextRole::Meta,
            p.text_primary,
            LayoutStyle::default().width_percent(1.0),
        );
        let btn_row = ctx.mount_box(
            banner,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let ev_cancel = Rc::clone(&self.internal_events);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, btn_row, move || {
                ev_cancel.borrow_mut().push(InternalEvent::CancelForm);
            });
        let ev_del = Rc::clone(&self.internal_events);
        Button::new(tr.text("shell.workspace.delete"))
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .mount_with(ctx, btn_row, move || {
                ev_del
                    .borrow_mut()
                    .push(InternalEvent::ConfirmDelete(target_id.clone()));
            });
    }
}

pub struct PeekTickInput<'a> {
    pub stage_size: LogicalSize,
    pub dt_s: f64,
    pub entries: &'a [WorkspaceEntry],
    pub active_id: Option<&'a WorkspaceId>,
    pub account: &'a PeekAccountSummary,
    pub tr: &'a Translate,
}

struct WorkspaceRowSpec<'a> {
    idx: usize,
    entry: &'a WorkspaceEntry,
    is_active: bool,
    allow_delete: bool,
}

fn mount_workspace_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: WorkspaceRowSpec<'_>,
    tr: &Translate,
    events: &Rc<RefCell<Vec<InternalEvent>>>,
) {
    let WorkspaceRowSpec {
        idx,
        entry,
        is_active,
        allow_delete,
    } = spec;
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let visual = if is_active {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_border(px(1.0), p.accent_border)
            .with_radius(theme.radius.control)
    } else {
        VisualStyle::default()
            .with_border(px(1.0), Color::TRANSPARENT)
            .with_radius(theme.radius.control)
    };
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(30.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(4.0), px(0.0))
            .flex_shrink(0.0),
        visual,
    );

    let select_area = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(7.0), px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0))
            .height_percent(1.0)
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_cursor(select_area, Cursor::Pointer);
    ctx.set_focusable(select_area, FocusPolicy::TabStop);
    let ev_sw = Rc::clone(events);
    let sw_id = entry.id.clone();
    wire_click_handler(ctx, select_area, false, move || {
        ev_sw
            .borrow_mut()
            .push(InternalEvent::Switch(sw_id.clone()));
    });

    let badge_text = if idx < 9 {
        format_smolstr!("{}", idx + 1)
    } else {
        SmolStr::new_static("•")
    };
    let (badge_bg, badge_fg) = if is_active {
        (p.accent, p.on_accent)
    } else {
        (p.sunken, p.text_muted)
    };
    let idx_badge = ctx.mount_box(
        select_area,
        LayoutStyle::default()
            .size(px(18.0), px(18.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(badge_bg)
            .with_radius(theme.radius.micro),
    );
    ctx.mount_text(
        idx_badge,
        badge_text,
        TextRole::Micro,
        badge_fg,
        LayoutStyle::default(),
    );

    let name_style = theme
        .text_style(
            TextRole::Label,
            if is_active {
                p.text_primary
            } else {
                p.text_secondary
            },
        )
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        select_area,
        entry.name.clone(),
        name_style,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let actions_row = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(2.0), px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let ev_ren = Rc::clone(events);
    let ren_id = entry.id.clone();
    let ren_name = entry.name.clone();
    IconButton::new(IconName::Sliders, tr.text("shell.workspace.rename"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .mount_with(ctx, actions_row, move || {
            ev_ren
                .borrow_mut()
                .push(InternalEvent::BeginRename(ren_id.clone(), ren_name.clone()));
        });

    if allow_delete {
        let ev_del = Rc::clone(events);
        let del_id = entry.id.clone();
        IconButton::new(IconName::Trash, tr.text("shell.workspace.delete"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, actions_row, move || {
                ev_del
                    .borrow_mut()
                    .push(InternalEvent::BeginDelete(del_id.clone()));
            });
    }
}

fn mount_account_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    account: &PeekAccountSummary,
    tr: &Translate,
    events: &Rc<RefCell<Vec<InternalEvent>>>,
) {
    let p = theme.palette;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(8.0), px(6.0)))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default()
            .with_background(p.sunken)
            .with_border(px(1.0), p.divider)
            .with_radius(theme.radius.control),
    );
    ctx.set_cursor(row, Cursor::Pointer);
    ctx.set_focusable(row, FocusPolicy::TabStop);
    let ev = Rc::clone(events);
    wire_click_handler(ctx, row, false, move || {
        ev.borrow_mut()
            .push(InternalEvent::OpenSettings(SettingsPageId::Account));
    });

    let left = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(7.0), px(0.0))
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    Icon::new(IconName::Wallet)
        .size(px(13.0))
        .color(if account.signed_in {
            p.market_up
        } else {
            p.text_muted
        })
        .mount(ctx, left);

    let text_col = ctx.mount_box(
        left,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), px(1.0)),
        VisualStyle::default(),
    );
    let (primary, secondary) = if account.signed_in {
        (
            account
                .short_address
                .clone()
                .unwrap_or_else(|| tr.text("shell.settings.account_card_manage")),
            account
                .plan_label
                .clone()
                .unwrap_or_else(|| tr.text("shell.settings.account_card_manage")),
        )
    } else {
        (
            tr.text("shell.settings.account_card_signed_out"),
            tr.text("shell.settings.account_card_signed_out_sub"),
        )
    };
    let primary_style = theme
        .text_style(TextRole::Label, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        text_col,
        primary,
        primary_style,
        LayoutStyle::default().width_percent(1.0),
    );
    let sub_style = theme
        .text_style(TextRole::Micro, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ctx.mount_text_styled(
        text_col,
        secondary,
        sub_style,
        LayoutStyle::default().width_percent(1.0),
    );

    Icon::new(IconName::ChevronRight)
        .size(px(11.0))
        .color(p.text_muted)
        .mount(ctx, row);
}

fn mount_settings_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    tr: &Translate,
    events: &Rc<RefCell<Vec<InternalEvent>>>,
) {
    let p = theme.palette;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(28.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default().with_radius(theme.radius.control),
    );
    ctx.set_cursor(row, Cursor::Pointer);
    ctx.set_focusable(row, FocusPolicy::TabStop);
    let ev = Rc::clone(events);
    wire_click_handler(ctx, row, false, move || {
        ev.borrow_mut()
            .push(InternalEvent::OpenSettings(SettingsPageId::Appearance));
    });

    let left = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(7.0), px(0.0)),
        VisualStyle::default(),
    );
    Icon::new(IconName::Settings)
        .size(px(13.0))
        .color(p.text_secondary)
        .mount(ctx, left);
    ctx.mount_text(
        left,
        tr.text("window.settings"),
        TextRole::Label,
        p.text_primary,
        LayoutStyle::default(),
    );

    let shortcut = if cfg!(target_os = "macos") {
        SmolStr::new_static("⌘,")
    } else {
        SmolStr::new_static("Ctrl+,")
    };
    ctx.mount_text(
        row,
        shortcut,
        TextRole::Micro,
        p.text_muted,
        LayoutStyle::default().flex_shrink(0.0),
    );
}

fn set_subtree_pointer_events(window: &mut Window, node: NodeId, enabled: bool) {
    let _ = window.tree.set_inherited_patch(
        node,
        InheritedPatch {
            pointer_events: InheritValue::Value(enabled),
            ..Default::default()
        },
    );
}

fn lerp_rect(a: LogicalRect, b: LogicalRect, p: f32) -> LogicalRect {
    let lerp = |u: f32, v: f32| u + (v - u) * p;
    LogicalRect::new(
        px(lerp(a.origin.x.value(), b.origin.x.value())),
        px(lerp(a.origin.y.value(), b.origin.y.value())),
        px(lerp(a.size.width.value(), b.size.width.value()).max(1.0)),
        px(lerp(a.size.height.value(), b.size.height.value()).max(1.0)),
    )
}
