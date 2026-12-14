use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{Locale, Translate};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{Badge, BadgeTone},
        input::TextInput,
        navigation::ScrollArea,
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition, attach_row_motion, wire_click_handler},
        surface::{GlassOverlay, Separator},
    },
    math::{CornerRadii, LogicalEdges, LogicalSize, px},
    style::{Clip, Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    persistence::{WorkspaceEntry, WorkspaceId, WorkspaceNameError, validate_workspace_name},
    status::clear_children,
};

use crate::chrome::{TITLEBAR_HEIGHT, TITLEBAR_INSET_X_PX};

pub const WORKSPACE_POPOVER_WIDTH: f32 = 264.0;

const POPOVER_TOP_OFFSET: f32 = TITLEBAR_HEIGHT + 4.0;
const POPOVER_EDGE_MARGIN: f32 = TITLEBAR_INSET_X_PX;
const POPOVER_Z_INDEX: i32 = 195;
const WORKSPACE_ROW_HEIGHT: f32 = 30.0;
const WORKSPACE_ROW_GAP: f32 = 3.0;
const MAX_LIST_VIEWPORT_HEIGHT: f32 = 280.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspacePopoverAction {
    SwitchWorkspace(WorkspaceId),
    AddWorkspace(SmolStr),
    RenameWorkspace(WorkspaceId, SmolStr),
    DeleteWorkspace(WorkspaceId),
}

pub struct WorkspacePopoverInput<'a> {
    pub viewport: LogicalSize,
    pub anchor_x: Option<f32>,
    pub entries: &'a [WorkspaceEntry],
    pub active_id: Option<&'a WorkspaceId>,
    pub tr: &'a Translate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum InlineForm {
    None,
    Add,
    Rename(WorkspaceId),
    DeleteConfirm(WorkspaceId),
}

enum InternalEvent {
    Dismiss,
    BeginAdd,
    BeginRename(WorkspaceId, SmolStr),
    BeginDelete(WorkspaceId),
    SubmitForm,
    CancelForm,
    ConfirmDelete(WorkspaceId),
    Switch(WorkspaceId),
}

#[derive(Clone, PartialEq, Eq)]
struct PopoverSignature {
    theme: ThemeConfig,
    locale: Locale,
    entries: Vec<(WorkspaceId, SmolStr)>,
    active_id: Option<WorkspaceId>,
    form_mode: InlineForm,
    form_error: Option<SmolStr>,
    scroll_height_px: Option<i32>,
}

pub struct WorkspacePopover {
    overlay_root: NodeId,
    active_scrim: Option<NodeId>,
    active_card: Option<NodeId>,
    open: bool,
    form_mode: InlineForm,
    form_draft: SmolStr,
    form_error: Option<SmolStr>,
    form_text_node: Option<NodeId>,
    pending_focus_input: bool,
    last_sig: Option<PopoverSignature>,
    last_anchor_left: Option<f32>,
    last_shell_theme: Option<ThemeConfig>,
    internal_events: Rc<RefCell<Vec<InternalEvent>>>,
    actions: Rc<RefCell<Vec<WorkspacePopoverAction>>>,
}

impl WorkspacePopover {
    pub fn mount(overlay_root: NodeId) -> Self {
        Self {
            overlay_root,
            active_scrim: None,
            active_card: None,
            open: false,
            form_mode: InlineForm::None,
            form_draft: SmolStr::new_static(""),
            form_error: None,
            form_text_node: None,
            pending_focus_input: false,
            last_sig: None,
            last_anchor_left: None,
            last_shell_theme: None,
            internal_events: Rc::new(RefCell::new(Vec::new())),
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub const fn has_active_form(&self) -> bool {
        !matches!(self.form_mode, InlineForm::None)
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.clear_form();
    }

    pub fn set_open(&mut self, open: bool) {
        if open {
            self.open();
        } else {
            self.close();
        }
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn handle_escape(&mut self) -> bool {
        if !self.open {
            return false;
        }
        if self.has_active_form() {
            self.clear_form();
            return true;
        }
        self.close();
        true
    }

    pub fn begin_add(&mut self) {
        self.open = true;
        self.form_mode = InlineForm::Add;
        self.form_draft = SmolStr::new_static("");
        self.form_error = None;
        self.pending_focus_input = true;
    }

    pub fn begin_rename(&mut self, id: WorkspaceId, current_name: impl Into<SmolStr>) {
        self.open = true;
        self.form_mode = InlineForm::Rename(id);
        self.form_draft = current_name.into();
        self.form_error = None;
        self.pending_focus_input = true;
    }

    pub fn begin_delete_confirm(&mut self, id: WorkspaceId) {
        self.open = true;
        self.form_mode = InlineForm::DeleteConfirm(id);
        self.form_error = None;
        self.form_text_node = None;
        self.pending_focus_input = false;
    }

    pub const fn active_scrim_node(&self) -> Option<NodeId> {
        self.active_scrim
    }

    pub const fn active_card_node(&self) -> Option<NodeId> {
        self.active_card
    }

    pub const fn form_text_node(&self) -> Option<NodeId> {
        self.form_text_node
    }

    pub fn form_error(&self) -> Option<&SmolStr> {
        self.form_error.as_ref()
    }

    pub fn process_events(
        &mut self,
        window: &Window,
        entries: &[WorkspaceEntry],
        tr: &Translate,
    ) -> bool {
        self.sync_form_editor(window);
        let events = std::mem::take(&mut *self.internal_events.borrow_mut());
        if events.is_empty() {
            return false;
        }
        let mut changed = false;
        for ev in events {
            match ev {
                InternalEvent::Dismiss => {
                    if self.open {
                        self.close();
                        changed = true;
                    }
                }
                InternalEvent::BeginAdd => {
                    self.begin_add();
                    changed = true;
                }
                InternalEvent::BeginRename(id, name) => {
                    self.begin_rename(id, name);
                    changed = true;
                }
                InternalEvent::BeginDelete(id) => {
                    if entries.len() > 1 {
                        self.begin_delete_confirm(id);
                        changed = true;
                    }
                }
                InternalEvent::CancelForm => {
                    if self.has_active_form() {
                        self.clear_form();
                        changed = true;
                    }
                }
                InternalEvent::SubmitForm => {
                    self.submit_form(window, entries, tr);
                    changed = true;
                }
                InternalEvent::ConfirmDelete(id) => {
                    if entries.len() > 1 {
                        self.actions
                            .borrow_mut()
                            .push(WorkspacePopoverAction::DeleteWorkspace(id));
                    }
                    self.clear_form();
                    changed = true;
                }
                InternalEvent::Switch(id) => {
                    self.actions
                        .borrow_mut()
                        .push(WorkspacePopoverAction::SwitchWorkspace(id));
                    self.close();
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn drain_actions(&self) -> Vec<WorkspacePopoverAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        input: WorkspacePopoverInput<'_>,
    ) {
        if !self.open {
            if let Some(scrim) = self.active_scrim.take() {
                OverlayTransition::animate_scrim_exit_and_remove(
                    window,
                    scrim,
                    self.active_card.take(),
                    theme,
                    OverlayDirection::FromTop,
                );
            }
            self.active_card = None;
            self.last_sig = None;
            self.last_anchor_left = None;
            self.last_shell_theme = None;
            self.form_text_node = None;
            self.pending_focus_input = false;
            return;
        }

        let stale_form = match &self.form_mode {
            InlineForm::Rename(id) => !input.entries.iter().any(|e| &e.id == id),
            InlineForm::DeleteConfirm(id) => {
                input.entries.len() <= 1 || !input.entries.iter().any(|e| &e.id == id)
            }
            InlineForm::None | InlineForm::Add => false,
        };
        if stale_form {
            self.clear_form();
        }

        let anchor_left = compute_anchor_left(input.anchor_x, input.viewport.width.value());
        let shell_missing = self
            .active_scrim
            .is_none_or(|scrim| !window.is_alive(scrim))
            || self.active_card.is_none_or(|card| !window.is_alive(card));

        let card = if shell_missing {
            if let Some(prev) = self.active_scrim.take()
                && window.is_alive(prev)
            {
                window.remove_node(prev);
            }
            let (scrim, card) = self.mount_shell(window, theme, anchor_left);
            self.active_scrim = Some(scrim);
            self.active_card = Some(card);
            self.last_anchor_left = Some(anchor_left);
            self.last_shell_theme = Some(theme.config);
            self.last_sig = None;
            card
        } else {
            let card = self.active_card.expect("alive card");
            let anchor_changed = self
                .last_anchor_left
                .is_none_or(|prev| (prev - anchor_left).abs() > 0.5);
            let theme_changed = self.last_shell_theme != Some(theme.config);
            if anchor_changed || theme_changed {
                let mut layout = card_layout_style(anchor_left);
                layout.clip = Clip::Rounded(CornerRadii::all(theme.radius.overlay));
                let _ = window.set_layout_style(card, layout);
                let _ =
                    window.set_visual_style(card, theme.surface_visual(SurfaceRole::GlassOverlay));
                self.last_anchor_left = Some(anchor_left);
                self.last_shell_theme = Some(theme.config);
                window.mark_scene_dirty();
            }
            card
        };

        let scroll_height =
            compute_scroll_height(input.entries.len(), input.viewport.height.value());
        let sig = PopoverSignature {
            theme: theme.config,
            locale: input.tr.locale(),
            entries: input
                .entries
                .iter()
                .map(|e| (e.id.clone(), e.name.clone()))
                .collect(),
            active_id: input.active_id.cloned(),
            form_mode: self.form_mode.clone(),
            form_error: self.form_error.clone(),
            scroll_height_px: scroll_height.map(|h| h.round() as i32),
        };
        if self.last_sig.as_ref() != Some(&sig) {
            self.rebuild_body(window, card, theme, scroll_height, &input);
            self.last_sig = Some(sig);
        }

        if self.pending_focus_input
            && let Some(text_node) = self.form_text_node
        {
            let _ = window.focus_node(text_node, false);
            self.pending_focus_input = false;
        }
    }

    fn mount_shell(
        &self,
        window: &mut Window,
        theme: &Arc<Theme>,
        anchor_left: f32,
    ) -> (NodeId, NodeId) {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let scrim = ctx.mount_box(
            self.overlay_root,
            LayoutStyle::default().absolute().inset_all(px(0.0)),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_z_index(scrim, POPOVER_Z_INDEX);
        let ev_dismiss = Rc::clone(&self.internal_events);
        ctx.window
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    ev_dismiss.borrow_mut().push(InternalEvent::Dismiss);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let card = GlassOverlay::new()
            .layout(card_layout_style(anchor_left))
            .z_index(POPOVER_Z_INDEX + 1)
            .mount(&mut ctx, scrim);
        OverlayTransition::animate_enter(&mut ctx, card, OverlayDirection::FromTop);
        ctx.window.mark_scene_dirty();
        (scrim, card)
    }

    fn rebuild_body(
        &mut self,
        window: &mut Window,
        card: NodeId,
        theme: &Arc<Theme>,
        scroll_height: Option<f32>,
        input: &WorkspacePopoverInput<'_>,
    ) {
        let entries = input.entries;
        let active_id = input.active_id;
        let tr = input.tr;
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        clear_children(&mut ctx, card);
        self.form_text_node = None;

        let p = theme.palette;
        let header = ctx.mount_box(
            card,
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

        let ev_add = Rc::clone(&self.internal_events);
        IconButton::new(IconName::Plus, tr.text("shell.workspace.add"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(&mut ctx, header, move || {
                ev_add.borrow_mut().push(InternalEvent::BeginAdd);
            });

        Separator::horizontal().mount(&mut ctx, card);

        match self.form_mode.clone() {
            InlineForm::None => {}
            InlineForm::Add | InlineForm::Rename(_) => {
                self.mount_inline_name_form(&mut ctx, card, theme, tr);
            }
            InlineForm::DeleteConfirm(target_id) => {
                let ws_name = entries
                    .iter()
                    .find(|e| e.id == target_id)
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| SmolStr::new_static(""));
                self.mount_delete_confirm_banner(&mut ctx, card, theme, target_id, &ws_name, tr);
            }
        }

        let list_parent = if let Some(height) = scroll_height {
            let (_, viewport) = ScrollArea::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .height(px(height))
                        .flex_shrink(0.0),
                )
                .mount(&mut ctx, card);
            viewport
        } else {
            card
        };

        let list_content = ctx.mount_box(
            list_parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), px(WORKSPACE_ROW_GAP))
                .flex_shrink(0.0),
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
            card,
            tr.text("shell.workspace.shortcut_hint"),
            TextRole::Micro,
            p.text_dim,
            LayoutStyle::default()
                .padding(LogicalEdges::new(px(4.0), px(2.0), px(4.0), px(0.0)))
                .flex_shrink(0.0),
        );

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
            theme.surface_visual(SurfaceRole::Content),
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

        let ev_key = Rc::clone(&self.internal_events);
        ctx.window
            .on_event(text_node, EventPhase::Target, move |ev, _| {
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

    fn clear_form(&mut self) {
        self.form_mode = InlineForm::None;
        self.form_draft = SmolStr::new_static("");
        self.form_error = None;
        self.form_text_node = None;
        self.pending_focus_input = false;
    }

    fn sync_form_editor(&mut self, window: &Window) {
        let Some(text_node) = self.form_text_node else {
            return;
        };
        let Some(live_text) = window.editor_text(text_node) else {
            return;
        };
        self.form_draft = SmolStr::new(live_text);
    }

    fn submit_form(&mut self, window: &Window, entries: &[WorkspaceEntry], tr: &Translate) {
        if let Some(live) = self
            .form_text_node
            .and_then(|n| window.editor_text(n))
            .map(SmolStr::new)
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
                    .push(WorkspacePopoverAction::AddWorkspace(validated));
                self.close();
            }
            InlineForm::Rename(id) => {
                self.actions
                    .borrow_mut()
                    .push(WorkspacePopoverAction::RenameWorkspace(id, validated));
                self.clear_form();
            }
            InlineForm::None | InlineForm::DeleteConfirm(_) => {}
        }
    }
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
    let rest_bg = if is_active {
        p.accent_soft
    } else {
        Color::TRANSPARENT
    };
    let visual = if is_active {
        VisualStyle::default()
            .with_background(rest_bg)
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
            .height(px(WORKSPACE_ROW_HEIGHT))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(4.0), px(0.0))
            .flex_shrink(0.0),
        visual,
    );
    attach_row_motion(ctx, row, rest_bg, false);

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
        (p.content, p.text_muted)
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
    IconButton::new(
        IconName::PencilSimpleLine,
        tr.text("shell.workspace.rename"),
    )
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

fn card_layout_style(anchor_left: f32) -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(anchor_left), px(POPOVER_TOP_OFFSET))
        .column()
        .width(px(WORKSPACE_POPOVER_WIDTH))
        .padding(LogicalEdges::all(px(10.0)))
        .gap(px(0.0), px(8.0))
}

fn compute_anchor_left(anchor_x: Option<f32>, viewport_width: f32) -> f32 {
    let max_left =
        (viewport_width - WORKSPACE_POPOVER_WIDTH - POPOVER_EDGE_MARGIN).max(POPOVER_EDGE_MARGIN);
    anchor_x
        .filter(|x| x.is_finite())
        .unwrap_or(POPOVER_EDGE_MARGIN)
        .clamp(POPOVER_EDGE_MARGIN, max_left)
}

fn compute_scroll_height(entry_count: usize, viewport_height: f32) -> Option<f32> {
    if entry_count == 0 {
        return None;
    }
    let natural_h = entry_count as f32 * WORKSPACE_ROW_HEIGHT
        + (entry_count.saturating_sub(1)) as f32 * WORKSPACE_ROW_GAP;
    let max_h =
        (viewport_height - POPOVER_TOP_OFFSET - 150.0).clamp(96.0, MAX_LIST_VIEWPORT_HEIGHT);
    (natural_h > max_h).then_some(max_h)
}
