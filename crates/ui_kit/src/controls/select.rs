use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;
use ui_core::{
    app::Window,
    color::Color,
    event::KeyCode,
    interaction::{
        EventPhase, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation, RoutedEvent,
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::{TextOverflow, TextWrap},
    tree::{FocusPolicy, NodeId, dirty::DirtyFlags},
};

use crate::{
    kit::{
        GlassOverlay, Icon, IconName, OverlayDirection, OverlayTransition, UiContext,
        attach_row_motion,
    },
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
};

#[derive(Clone, Debug)]
pub struct SelectOption {
    pub id: SmolStr,
    pub label: SmolStr,
    pub meta: Option<SmolStr>,
}

impl SelectOption {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            meta: None,
        }
    }

    pub fn meta(mut self, meta: impl Into<SmolStr>) -> Self {
        self.meta = Some(meta.into());
        self
    }
}

pub struct Select {
    pub options: Vec<SelectOption>,
    pub selected: Option<usize>,
    pub placeholder: SmolStr,
    pub size: ControlSize,
    pub width: LogicalPx,
    pub popup_min_width: LogicalPx,
    pub disabled: bool,
    pub animate_enter: bool,
}

impl Select {
    pub fn new(options: Vec<SelectOption>, selected: Option<usize>) -> Self {
        Self {
            options,
            selected,
            placeholder: SmolStr::new_static("Select..."),
            size: ControlSize::Sm,
            width: px(140.0),
            popup_min_width: px(0.0),
            disabled: false,
            animate_enter: true,
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn placeholder(mut self, text: impl Into<SmolStr>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = width;
        self
    }

    pub const fn popup_min_width(mut self, width: LogicalPx) -> Self {
        self.popup_min_width = width;
        self
    }

    pub const fn animate_enter(mut self, animate: bool) -> Self {
        self.animate_enter = animate;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_boxed(ctx, parent, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: impl FnMut(usize) + 'static,
    ) -> NodeId {
        self.mount_boxed(ctx, parent, Some(Box::new(on_select)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Box<dyn FnMut(usize)>>,
    ) -> NodeId {
        let h = ctx.theme.density.control_height(self.size);
        let p = ctx.theme.palette;
        let mut vis = ctx
            .theme
            .surface_visual(SurfaceRole::Content)
            .with_border(px(1.0), p.content_border);
        if self.disabled {
            vis = vis.with_opacity(0.45);
        }
        let trigger = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .size(self.width, h)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(6.0), px(0.0))
                .overflow_hidden(),
            vis,
        );
        let current_label = self
            .selected
            .and_then(|i| self.options.get(i))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| self.placeholder.clone());
        let fg = if self.selected.is_some() {
            p.text_primary
        } else {
            p.text_muted
        };
        ctx.set_a11y(
            trigger,
            accesskit::Role::ComboBox,
            current_label.clone(),
            self.selected
                .and_then(|i| self.options.get(i))
                .map(|o| o.label.clone()),
        );
        ctx.set_focusable(
            trigger,
            if self.disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        ctx.set_cursor(
            trigger,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );
        ctx.set_enabled(trigger, !self.disabled);
        apply_select_trigger_style(ctx.window, trigger, &ctx.theme, false, self.disabled);

        let mut label_style = ctx.theme.text_style(TextRole::Body, fg);
        label_style.wrap = TextWrap::NoWrap;
        label_style.overflow = TextOverflow::Ellipsis;
        label_style.max_lines = Some(1);
        let label_node = ctx.mount_text_styled(
            trigger,
            current_label.clone(),
            label_style,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        ctx.window
            .tree
            .rare_mut(label_node)
            .expect("live select label")
            .pointer_transparent = true;

        let chevron_slot = ctx.mount_box(
            trigger,
            LayoutStyle::default()
                .row()
                .size(px(11.0), px(11.0))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window
            .tree
            .rare_mut(chevron_slot)
            .expect("live select chevron slot")
            .pointer_transparent = true;
        mount_chevron_icon(ctx, chevron_slot, false);

        if !self.disabled {
            let on_select_shared = on_select.map(|cb| Rc::new(RefCell::new(cb)));
            let runtime = Rc::new(RefCell::new(SelectRuntime {
                options: self.options.clone(),
                selected: self.selected,
                width: self.width,
                popup_min_width: self.popup_min_width,
                animate_enter: self.animate_enter,
                theme: Arc::clone(&ctx.theme),
                trigger,
                label_node,
                chevron_slot,
                last_auto_a11y_label: current_label,
                open_popup: None,
                on_select: on_select_shared,
            }));
            ctx.window.interaction.on_event(
                trigger,
                EventPhase::Target,
                move |ev, window| match ev.event {
                    RoutedEvent::Click { .. } => {
                        toggle_select_popup(&runtime, window, false);
                        Propagation::Stop
                    }
                    RoutedEvent::KeyDown {
                        key: KeyCode::Enter | KeyCode::Space,
                        repeat: false,
                        ..
                    } => {
                        toggle_select_popup(&runtime, window, true);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                },
            );
        }

        trigger
    }
}

type SelectCallback = Rc<RefCell<Box<dyn FnMut(usize)>>>;

struct SelectRuntime {
    options: Vec<SelectOption>,
    selected: Option<usize>,
    width: LogicalPx,
    popup_min_width: LogicalPx,
    animate_enter: bool,
    theme: Arc<Theme>,
    trigger: NodeId,
    label_node: NodeId,
    chevron_slot: NodeId,
    last_auto_a11y_label: SmolStr,
    open_popup: Option<(NodeId, PopupId)>,
    on_select: Option<SelectCallback>,
}

fn mount_chevron_icon(ctx: &mut UiContext<'_>, slot: NodeId, open: bool) {
    let icon = Icon::new(if open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    })
    .size(px(11.0))
    .color(ctx.theme.palette.text_muted)
    .mount(ctx, slot);
    ctx.window
        .tree
        .rare_mut(icon)
        .expect("live select chevron")
        .pointer_transparent = true;
}

fn apply_select_trigger_style(
    window: &mut Window,
    trigger: NodeId,
    theme: &Theme,
    open: bool,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let p = theme.palette;
    let m = theme.motion;
    let rest_bg = p.content;
    let hover_bg = blend_over(p.hover_veil, rest_bg);
    let press_bg = blend_over(p.active_veil, rest_bg);
    let rest_border = if open { p.accent } else { p.content_border };
    let hover_border = if open {
        p.accent
    } else {
        p.text_muted.with_opacity(0.48)
    };
    let press_border = if open { p.accent } else { p.accent_border };
    let _ = window.tree.set_visual_style(
        trigger,
        Arc::new(
            theme
                .surface_visual(SurfaceRole::Content)
                .with_border(px(1.0), rest_border),
        ),
    );
    window.set_state_style(
        trigger,
        NodeStateStyle::default()
            .with_rest(
                StateStyleTarget::default()
                    .with_fill(rest_bg)
                    .with_border_color(rest_border),
            )
            .with_hover(
                StateStyleTarget::default()
                    .with_fill(hover_bg)
                    .with_border_color(hover_border),
            )
            .with_pressed(
                StateStyleTarget::default()
                    .with_fill(press_bg)
                    .with_border_color(press_border),
            )
            .with_focused(
                StateStyleTarget::default()
                    .with_fill(rest_bg)
                    .with_border_color(p.accent),
            )
            .with_focus_ring(theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
}

fn sync_trigger_open_visual(
    window: &mut Window,
    trigger: NodeId,
    chevron_slot: NodeId,
    theme: &Arc<Theme>,
    open: bool,
) {
    apply_select_trigger_style(window, trigger, theme, open, false);
    while let Some(child) = window.tree.first_child(chevron_slot) {
        window.remove_node(child);
    }
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    mount_chevron_icon(&mut ctx, chevron_slot, open);
}

fn toggle_select_popup(
    runtime: &Rc<RefCell<SelectRuntime>>,
    window: &mut Window,
    from_keyboard: bool,
) {
    if runtime.borrow().open_popup.is_some() {
        dismiss_select_popup(runtime, window, true);
        return;
    }
    open_select_popup(runtime, window, from_keyboard);
}

fn open_select_popup(
    runtime: &Rc<RefCell<SelectRuntime>>,
    window: &mut Window,
    from_keyboard: bool,
) {
    let (options, selected, width, popup_min_width, animate_enter, theme, trigger, chevron_slot) = {
        let rt = runtime.borrow();
        if rt.options.is_empty() {
            return;
        }
        (
            rt.options.clone(),
            rt.selected,
            rt.width,
            rt.popup_min_width,
            rt.animate_enter,
            Arc::clone(&rt.theme),
            rt.trigger,
            rt.chevron_slot,
        )
    };

    let anchor = window.node_screen_rect(trigger);
    let popup_w = width
        .value()
        .max(popup_min_width.value())
        .max(anchor.size.width.value());
    let max_popup_h = (window.viewport.height.value() - 16.0).max(80.0);
    let init_y = anchor.origin.y.value() + anchor.size.height.value() + 4.0;
    let root = window.tree.root();

    let (list, pid, focus_row) = {
        let mut ctx = UiContext::new(window, Arc::clone(&theme));
        let list = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(anchor.origin.x, px(init_y))
                    .width(px(popup_w))
                    .max_size(px(popup_w), px(max_popup_h))
                    .padding(LogicalEdges::all(px(4.0)))
                    .gap(px(0.0), px(2.0))
                    .overflow_hidden(),
            )
            .z_index(160)
            .mount(&mut ctx, root);
        if animate_enter {
            OverlayTransition::animate_enter(&mut ctx, list, OverlayDirection::FromTop);
        }
        ctx.set_a11y(
            list,
            accesskit::Role::ListBox,
            SmolStr::new_static("options"),
            None,
        );
        ctx.window
            .tree
            .rare_mut(list)
            .expect("live select list")
            .is_popup_root = true;

        let mut rows = Vec::with_capacity(options.len());
        for (idx, opt) in options.iter().enumerate() {
            let is_sel = selected == Some(idx);
            let row_bg = if is_sel {
                ctx.theme.palette.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let row = ctx.mount_box(
                list,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(ctx.theme.density.row_height)
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(6.0), px(0.0))
                    .overflow_hidden(),
                VisualStyle::default()
                    .with_background(row_bg)
                    .with_radius(ctx.theme.radius.control),
            );
            rows.push(row);
            ctx.set_a11y(row, accesskit::Role::ListBoxOption, opt.label.clone(), None);
            ctx.set_focusable(row, FocusPolicy::TabStop);
            ctx.set_cursor(row, Cursor::Pointer);
            attach_row_motion(&mut ctx, row, row_bg, false);

            let rt_pick = Rc::clone(runtime);
            ctx.window
                .interaction
                .on_event(row, EventPhase::Target, move |ev, win| match ev.event {
                    RoutedEvent::Click { .. }
                    | RoutedEvent::KeyDown {
                        key: KeyCode::Enter | KeyCode::Space,
                        repeat: false,
                        ..
                    } => {
                        select_option(&rt_pick, win, idx, true);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                });

            let mut opt_style = ctx.theme.text_style(
                TextRole::Body,
                if is_sel {
                    ctx.theme.palette.accent
                } else {
                    ctx.theme.palette.text_primary
                },
            );
            opt_style.wrap = TextWrap::NoWrap;
            opt_style.overflow = TextOverflow::Ellipsis;
            opt_style.max_lines = Some(1);
            let lbl = ctx.mount_text_styled(
                row,
                opt.label.clone(),
                opt_style,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0)),
            );
            ctx.window
                .tree
                .rare_mut(lbl)
                .expect("live option label")
                .pointer_transparent = true;

            if let Some(meta) = &opt.meta {
                let mut meta_style = ctx
                    .theme
                    .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
                meta_style.wrap = TextWrap::NoWrap;
                meta_style.max_lines = Some(1);
                let mnode = ctx.mount_text_styled(
                    row,
                    meta.clone(),
                    meta_style,
                    LayoutStyle::default().flex_shrink(0.0),
                );
                ctx.window
                    .tree
                    .rare_mut(mnode)
                    .expect("live option meta")
                    .pointer_transparent = true;
            }
        }

        let rt_key = Rc::clone(runtime);
        let count = options.len();
        let rows_for_keys = rows.clone();
        ctx.window
            .interaction
            .on_event(list, EventPhase::Bubble, move |ev, win| {
                if let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                {
                    let cur = rt_key.borrow().selected.unwrap_or(0);
                    let next = match key {
                        KeyCode::ArrowDown => Some((cur + 1) % count),
                        KeyCode::ArrowUp => Some((cur + count - 1) % count),
                        _ => None,
                    };
                    if let Some(target_idx) = next {
                        select_option(&rt_key, win, target_idx, false);
                        win.interaction
                            .focus
                            .focus(&win.tree, rows_for_keys[target_idx], true);
                        return Propagation::Stop;
                    }
                }
                Propagation::Continue
            });

        let rt_dismiss = Rc::clone(runtime);
        let pid = ctx.window.interaction.popups.open_owned(
            list,
            trigger,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: PopupSide::Bottom,
                offset: 4.0,
                margin: 6.0,
            }),
            Some(Box::new(move |_, win| {
                dismiss_select_popup(&rt_dismiss, win, false);
            })),
        );
        let focus_row = rows[selected.unwrap_or(0).min(rows.len() - 1)];
        (list, pid, focus_row)
    };

    runtime.borrow_mut().open_popup = Some((list, pid));
    window
        .interaction
        .focus
        .focus(&window.tree, focus_row, from_keyboard);
    sync_trigger_open_visual(window, trigger, chevron_slot, &theme, true);
}

fn select_option(
    runtime: &Rc<RefCell<SelectRuntime>>,
    window: &mut Window,
    idx: usize,
    close_after: bool,
) {
    let (trigger, label_node, label, prev_auto, text_primary, cb_opt) = {
        let mut rt = runtime.borrow_mut();
        let label = rt.options[idx].label.clone();
        rt.selected = Some(idx);
        let prev_auto = std::mem::replace(&mut rt.last_auto_a11y_label, label.clone());
        (
            rt.trigger,
            rt.label_node,
            label,
            prev_auto,
            rt.theme.palette.text_primary,
            rt.on_select.as_ref().map(Rc::clone),
        )
    };

    let mut content = window
        .texts
        .get(label_node)
        .cloned()
        .expect("live select label text");
    content.text = label.clone();
    content.version = content.version.wrapping_add(1);
    content
        .style_override
        .as_mut()
        .expect("select label style")
        .color = text_primary;
    window.texts.set(label_node, content);
    window
        .tree
        .mark_dirty(label_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);

    let rare = window.tree.rare_mut(trigger).expect("live select trigger");
    rare.a11y_value = Some(label.clone());
    if rare.a11y_label.as_ref() == Some(&prev_auto) {
        rare.a11y_label = Some(label);
    }

    if close_after {
        dismiss_select_popup(runtime, window, true);
    }

    if let Some(cb) = cb_opt {
        (cb.borrow_mut())(idx);
    }
}

fn dismiss_select_popup(
    runtime: &Rc<RefCell<SelectRuntime>>,
    window: &mut Window,
    discard_from_stack: bool,
) {
    let ((list, pid), trigger, chevron_slot, theme) = {
        let mut rt = runtime.borrow_mut();
        (
            rt.open_popup.take().expect("open select popup"),
            rt.trigger,
            rt.chevron_slot,
            Arc::clone(&rt.theme),
        )
    };
    if discard_from_stack {
        window.interaction.popups.discard(pid);
    }
    OverlayTransition::animate_exit_and_remove(window, list, &theme, OverlayDirection::FromTop);
    sync_trigger_open_visual(window, trigger, chevron_slot, &theme, false);
}
