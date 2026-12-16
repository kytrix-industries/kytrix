use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    controls::{input::SearchInput, navigation::ScrollArea},
    event::KeyCode,
    interaction::{
        EventPhase, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation,
        RoutedEvent,
    },
    kit::{
        context::{UiContext, ls, row_bar},
        icon::{Icon, IconName},
        interactive::{
            OverlayDirection, OverlayTransition, attach_row_motion, is_activate, st_b, st_bg,
        },
        surface::EmptyState,
    },
    math::{LogicalEdges, LogicalPx, px},
    resources::{ImageContent, ImageFit},
    style::{Cursor, InheritValue, InheritedPatch, NodeStateStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, OverlaySurfaceRole, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectTone {
    #[default]
    Default,
    Ghost,
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SelectOption {
        meta: Option<SmolStr> = None,
        trigger_label: Option<SmolStr> = None,
        icon: Option<IconName> = None,
    }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some meta: SmolStr;
        into_some trigger_label: SmolStr;
        const_some icon: IconName;
    }
}

impl SelectOption {
    fn trigger_text(&self) -> SmolStr {
        self.trigger_label
            .clone()
            .unwrap_or_else(|| self.label.clone())
    }
}

const fn chevron_for(side: PopupSide, open: bool) -> IconName {
    if matches!(side, PopupSide::Top) != open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    }
}

const fn overlay_dir(side: PopupSide) -> OverlayDirection {
    match side {
        PopupSide::Top => OverlayDirection::FromBottom,
        _ => OverlayDirection::FromTop,
    }
}

fn apply_trigger_style(
    window: &mut Window,
    trigger: NodeId,
    theme: &Theme,
    tone: SelectTone,
    open: bool,
    disabled: bool,
) {
    let (p, m) = (theme.palette, theme.motion);
    let mut vis = match tone {
        SelectTone::Default => {
            let border = if open { p.accent } else { p.border_default };
            theme
                .surface_visual(SurfaceRole::InputWell)
                .with_border(px(1.0), border)
        }
        SelectTone::Ghost => {
            let bg = if open {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base)
        }
    };
    if disabled {
        vis = vis.with_opacity(0.45);
    }
    let _ = window.set_visual_style(trigger, vis);
    window.set_focus_policy(
        trigger,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        trigger,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
    if disabled {
        window.set_state_style(trigger, NodeStateStyle::default());
        return;
    }
    match tone {
        SelectTone::Default => {
            let border = if open {
                (p.accent, p.accent, p.accent)
            } else {
                (
                    p.border_default,
                    p.text_muted.with_opacity(0.48),
                    p.accent_border,
                )
            };
            window.set_state_style(
                trigger,
                NodeStateStyle::default()
                    .with_rest(st_b(p.input_well, border.0))
                    .with_hover(st_b(blend_over(p.hover_veil, p.input_well), border.1))
                    .with_pressed(st_b(blend_over(p.active_veil, p.input_well), border.2))
                    .with_focused(st_b(p.input_well, p.accent))
                    .with_focus_ring(theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
        SelectTone::Ghost => {
            let rest = if open {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let hover = if open {
                blend_over(p.hover_veil, p.accent_soft)
            } else {
                p.hover_veil
            };
            let pressed = if open {
                blend_over(p.active_veil, p.accent_soft)
            } else {
                p.active_veil
            };
            window.set_state_style(
                trigger,
                NodeStateStyle::default()
                    .with_rest(st_bg(rest))
                    .with_hover(st_bg(hover))
                    .with_pressed(st_bg(pressed))
                    .with_focus_ring(theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
        }
    }
}

fn sync_trigger_chevron(
    window: &mut Window,
    chevron: NodeId,
    side: PopupSide,
    open: bool,
    theme: &Theme,
) {
    let icon = chevron_for(side, open);
    let img = Icon::new(icon)
        .icon_size(IconSize::Xs)
        .rasterize(window.scale());
    window.set_image(
        chevron,
        ImageContent::new(icon.resource_id(), img)
            .with_fit(ImageFit::Contain)
            .with_tint(theme.palette.text_muted),
    );
}

fn sync_trigger_display(
    window: &mut Window,
    trigger: NodeId,
    label_node: Option<NodeId>,
    trigger_icon_node: Option<NodeId>,
    options: &[SelectOption],
    selected: Option<usize>,
    placeholder: &SmolStr,
    theme: &Theme,
) {
    let p = theme.palette;
    let sel_opt = selected.and_then(|i| options.get(i));
    let sel = sel_opt.map(SelectOption::trigger_text);
    let cur = sel.clone().unwrap_or_else(|| placeholder.clone());
    let fg = if sel.is_some() {
        p.text_primary
    } else {
        p.text_muted
    };
    if let Some(ln) = label_node
        && let Some(mut c) = window.text_content(ln).cloned()
    {
        (c.text, c.version) = (cur.clone(), c.version.wrapping_add(1));
        c.style_override.as_mut().expect("trigger text style").color = fg;
        window.set_text_content(ln, c);
    }
    if let Some(in_node) = trigger_icon_node
        && let Some(ic_name) = sel_opt.and_then(|o| o.icon)
    {
        Icon::new(ic_name)
            .icon_size(IconSize::Sm)
            .update_node(window, in_node, fg);
    }
    window.set_a11y_value(trigger, sel);
    window.set_a11y_label(trigger, cur);
}

struct OptionRowNodes {
    row: NodeId,
}

fn mount_option_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    opt: &SelectOption,
    is_sel: bool,
    is_hi: bool,
) -> OptionRowNodes {
    let p = ctx.theme.palette;
    let bg = if is_sel {
        p.accent_soft
    } else if is_hi {
        p.hover_veil
    } else {
        Color::TRANSPARENT
    };
    let row = ctx.box_bg(
        parent,
        row_bar(ctx.theme.chrome.row_height, ctx.theme.spacing.sm, 6.0)
            .flex_shrink(0.0)
            .overflow_hidden(),
        bg,
        ctx.theme.radius.base,
    );
    ctx.configure_interactive(
        row,
        accesskit::Role::ListBoxOption,
        opt.label.clone(),
        None,
        false,
        Cursor::Pointer,
    );
    ctx.set_a11y_selected(row, Some(is_sel));
    attach_row_motion(ctx, row, bg, false);
    let check_slot = ctx.mount_box(
        row,
        ls().row()
            .size(px(14.0), px(14.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_center(),
        VisualStyle::default(),
    );
    ctx.set_pointer_transparent(check_slot);
    if is_sel {
        let check = ctx.icon(check_slot, IconName::Check, IconSize::Xs.px().0, p.accent);
        ctx.set_pointer_transparent(check);
    }
    let _ = opt.icon.map(|icon_name| {
        let icon_node = ctx.icon(
            row,
            icon_name,
            IconSize::Sm.px().0,
            if is_sel { p.accent } else { p.text_secondary },
        );
        ctx.set_pointer_transparent(icon_node);
        (icon_node, icon_name)
    });
    let _label = ctx.mount_ellipsis(
        row,
        opt.label.clone(),
        TextRole::ControlLabel,
        if is_sel { p.accent } else { p.text_primary },
    );
    if let Some(meta) = &opt.meta {
        let mut ms = ctx.theme.text_style(TextRole::Meta, p.text_muted);
        (ms.wrap, ms.max_lines) = (TextWrap::NoWrap, Some(1));
        let mn = ctx.mount_text_styled(row, meta.clone(), ms, ls().flex_shrink(0.0));
        ctx.set_pointer_transparent(mn);
    }
    OptionRowNodes { row }
}

fn update_row_highlight(
    window: &mut Window,
    theme: &Arc<Theme>,
    row: &OptionRowNodes,
    is_sel: bool,
    is_hi: bool,
) {
    let p = theme.palette;
    let bg = if is_sel {
        p.accent_soft
    } else if is_hi {
        p.hover_veil
    } else {
        Color::TRANSPARENT
    };
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    ctx.set_visual_style(
        row.row,
        VisualStyle::default()
            .with_background(bg)
            .with_radius(theme.radius.base),
    );
    attach_row_motion(&mut ctx, row.row, bg, false);
}

struct SelectOpenState {
    list: NodeId,
    pid: PopupId,
    rows: Vec<OptionRowNodes>,
    highlighted: Option<usize>,
}

struct SelectState {
    options: Vec<SelectOption>,
    selected: Option<usize>,
    disabled: bool,
    open: Option<SelectOpenState>,
}

struct SelectRt {
    placeholder: SmolStr,
    tone: SelectTone,
    min_w: f32,
    max_h: f32,
    popup_side: PopupSide,
    popup_align: PopupAlign,
    anim: bool,
    theme: Arc<Theme>,
    trigger: NodeId,
    trigger_icon_node: Option<NodeId>,
    label_node: Option<NodeId>,
    chevron_node: NodeId,
    on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    state: RefCell<SelectState>,
}

#[derive(Clone)]
pub struct SelectHandle {
    rt: Rc<SelectRt>,
}

impl SelectHandle {
    pub fn root(&self) -> NodeId {
        self.rt.trigger
    }

    pub fn selected(&self) -> Option<usize> {
        self.rt.state.borrow().selected
    }

    pub fn is_open(&self) -> bool {
        self.rt.state.borrow().open.is_some()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Option<usize>,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let next = {
            let mut st = self.rt.state.borrow_mut();
            let clamped = selected.filter(|&i| i < st.options.len());
            if st.selected == clamped {
                return false;
            }
            st.selected = clamped;
            clamped
        };
        let st = self.rt.state.borrow();
        sync_trigger_display(
            window,
            self.rt.trigger,
            self.rt.label_node,
            self.rt.trigger_icon_node,
            &st.options,
            next,
            &self.rt.placeholder,
            theme,
        );
        true
    }

    pub fn set_options(
        &mut self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Option<usize>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.rt.trigger) {
            return;
        }
        if self.is_open() {
            let _ = self.close(window);
        }
        {
            let mut st = self.rt.state.borrow_mut();
            st.options = options;
            st.selected = selected.filter(|&i| i < st.options.len());
        }
        let st = self.rt.state.borrow();
        sync_trigger_display(
            window,
            self.rt.trigger,
            self.rt.label_node,
            self.rt.trigger_icon_node,
            &st.options,
            st.selected,
            &self.rt.placeholder,
            theme,
        );
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let prev = {
            let mut st = self.rt.state.borrow_mut();
            if st.disabled == disabled {
                return false;
            }
            st.disabled = disabled;
            prev_open(&st)
        };
        if disabled && let Some(pid) = prev {
            window.dismiss_overlay(pid);
        }
        let open = self.rt.state.borrow().open.is_some();
        apply_trigger_style(window, self.rt.trigger, theme, self.rt.tone, open, disabled);
        true
    }

    pub fn open(&mut self, window: &mut Window, kbd: bool) -> bool {
        let st = self.rt.state.borrow();
        if st.disabled || st.open.is_some() || st.options.is_empty() {
            return false;
        }
        drop(st);
        open_select_popup(&self.rt, window, kbd);
        true
    }

    pub fn close(&mut self, window: &mut Window) -> bool {
        let pid = self.rt.state.borrow().open.as_ref().map(|o| o.pid);
        match pid {
            Some(id) => window.dismiss_overlay(id),
            None => false,
        }
    }
}

fn prev_open(st: &SelectState) -> Option<PopupId> {
    st.open.as_ref().map(|o| o.pid)
}

widget_struct! {
    pub struct Select {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        size: ControlSize = ControlSize::Sm,
        tone: SelectTone = SelectTone::Default,
        width: LogicalPx = px(140.0),
        fit_content: bool = false,
        popup_min_width: LogicalPx = px(0.0),
        max_popup_height: LogicalPx = px(280.0),
        popup_side: PopupSide = PopupSide::Bottom,
        popup_align: PopupAlign = PopupAlign::Start,
        leading_icon: Option<IconName> = None,
        icon_only_trigger: bool = false,
        tooltip: Option<SmolStr> = None,
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Option<usize> => selected: Option<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        const size: ControlSize;
        const tone: SelectTone;
        const width: LogicalPx;
        const fit_content: bool;
        const popup_min_width: LogicalPx;
        const max_popup_height: LogicalPx;
        const popup_side: PopupSide;
        const popup_align: PopupAlign;
        const_some leading_icon: IconName;
        const icon_only_trigger: bool;
        into_some tooltip: SmolStr;
        const animate_enter: bool;
    }
}

impl Select {
    mount_opt!(rc SelectHandle, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SelectHandle {
        let p = ctx.theme.palette;
        let trigger_h = self.size.height();
        let trigger_layout = if self.fit_content {
            let (pad_x, gap_x) = if self.icon_only_trigger {
                (px(6.0), px(4.0))
            } else {
                (self.size.pad_x(), ctx.theme.spacing.xs)
            };
            ls().row()
                .height(trigger_h)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(pad_x, px(0.0)))
                .align_center()
                .gap(gap_x, px(0.0))
                .overflow_hidden()
        } else {
            row_bar(trigger_h, px(8.0), 6.0)
                .width(self.width)
                .justify_between()
                .overflow_hidden()
        };
        let trigger = ctx.mount_box(parent, trigger_layout, VisualStyle::default());
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(trigger, Some(tip.clone()));
        }
        let sel_opt = self.selected.and_then(|i| self.options.get(i));
        let sel = sel_opt.map(SelectOption::trigger_text);
        let cur = sel.clone().unwrap_or_else(|| self.placeholder.clone());
        let fg = if sel.is_some() {
            p.text_primary
        } else {
            p.text_muted
        };
        ctx.configure_interactive(
            trigger,
            accesskit::Role::ComboBox,
            cur.clone(),
            sel,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_expanded(trigger, Some(false));
        apply_trigger_style(
            ctx.window,
            trigger,
            &ctx.theme,
            self.tone,
            false,
            self.disabled,
        );
        let (trigger_icon_node, label_node) = if self.icon_only_trigger {
            let icon = sel_opt
                .and_then(|o| o.icon)
                .or(self.leading_icon)
                .unwrap_or(IconName::Activity);
            let icon_node = ctx.icon(trigger, icon, self.size.icon_size().px().0, fg);
            ctx.set_pointer_transparent(icon_node);
            (Some(icon_node), None)
        } else {
            if let Some(icon) = self.leading_icon {
                let lead = ctx.icon(trigger, icon, self.size.icon_size().px().0, p.text_muted);
                ctx.set_pointer_transparent(lead);
            }
            let mut label_ts = ctx.theme.text_style(self.size.text_role(), fg);
            label_ts.wrap = TextWrap::NoWrap;
            label_ts.overflow = TextOverflow::Ellipsis;
            label_ts.max_lines = Some(1);
            let label_layout = if self.fit_content {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0))
            };
            let label_node = ctx.mount_text_styled(trigger, cur, label_ts, label_layout);
            ctx.set_pointer_transparent(label_node);
            (None, Some(label_node))
        };
        let chevron_icon = chevron_for(self.popup_side, false);
        let chevron_node = ctx.icon(trigger, chevron_icon, IconSize::Xs.px().0, p.text_muted);
        ctx.set_pointer_transparent(chevron_node);
        let min_w = if self.fit_content {
            self.popup_min_width.0
        } else {
            self.width.0.max(self.popup_min_width.0)
        };
        let rt = Rc::new(SelectRt {
            placeholder: self.placeholder.clone(),
            tone: self.tone,
            min_w,
            max_h: self.max_popup_height.0,
            popup_side: self.popup_side,
            popup_align: self.popup_align,
            anim: self.animate_enter,
            theme: Arc::clone(&ctx.theme),
            trigger,
            trigger_icon_node,
            label_node,
            chevron_node,
            on_select,
            state: RefCell::new(SelectState {
                options: self.options.clone(),
                selected: self.selected.filter(|&i| i < self.options.len()),
                disabled: self.disabled,
                open: None,
            }),
        });
        let rt_click = Rc::clone(&rt);
        ctx.window
            .on_event(trigger, EventPhase::Target, move |ev, win| {
                if !is_activate(&ev.event) {
                    return Propagation::Continue;
                }
                if rt_click.state.borrow().disabled {
                    return Propagation::Stop;
                }
                open_select_popup(
                    &rt_click,
                    win,
                    matches!(ev.event, RoutedEvent::KeyDown { .. }),
                );
                Propagation::Stop
            });
        SelectHandle { rt }
    }
}

fn sync_select_open(win: &mut Window, rt: &SelectRt, open: bool) {
    win.set_a11y_expanded(rt.trigger, Some(open));
    let disabled = rt.state.borrow().disabled;
    apply_trigger_style(win, rt.trigger, &rt.theme, rt.tone, open, disabled);
    sync_trigger_chevron(win, rt.chevron_node, rt.popup_side, open, &rt.theme);
    win.mark_scene_dirty();
}

fn set_select_highlight(rt: &Rc<SelectRt>, win: &mut Window, next: usize, focus_kbd: bool) {
    let (prev_hi, selected, row_node) = {
        let mut st = rt.state.borrow_mut();
        let sel = st.selected;
        let open = st.open.as_mut().expect("open select");
        let prev = open.highlighted.expect("select highlight");
        if prev == next {
            return;
        }
        open.highlighted = Some(next);
        (prev, sel, open.rows[next].row)
    };
    let st = rt.state.borrow();
    let open = st.open.as_ref().expect("open select");
    update_row_highlight(
        win,
        &rt.theme,
        &open.rows[prev_hi],
        selected == Some(prev_hi),
        false,
    );
    update_row_highlight(
        win,
        &rt.theme,
        &open.rows[next],
        selected == Some(next),
        true,
    );
    drop(st);
    let _ = win.focus_node(row_node, focus_kbd);
}

fn commit_select_option(rt: &Rc<SelectRt>, window: &mut Window, idx: usize) {
    rt.state.borrow_mut().selected = Some(idx);
    {
        let st = rt.state.borrow();
        sync_trigger_display(
            window,
            rt.trigger,
            rt.label_node,
            rt.trigger_icon_node,
            &st.options,
            Some(idx),
            &rt.placeholder,
            &rt.theme,
        );
    }
    let pid = rt.state.borrow().open.as_ref().expect("open select").pid;
    window.dismiss_overlay(pid);
    if let Some(cb) = &rt.on_select {
        (cb.borrow_mut())(idx);
    }
}

fn open_select_popup(rt: &Rc<SelectRt>, window: &mut Window, from_kb: bool) {
    let (options, selected) = {
        let st = rt.state.borrow();
        (st.options.clone(), st.selected)
    };
    if options.is_empty() {
        return;
    }
    let anchor = window.node_screen_rect(rt.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let vp_max_h = (window.viewport().height.0 - 16.0).max(80.0);
    let max_h = rt.max_h.min(vp_max_h).max(80.0);
    let init_hi = selected.unwrap_or(0).min(options.len() - 1);
    let vis = rt
        .theme
        .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
    let lay = ls()
        .column()
        .absolute()
        .inset_xy(
            anchor.origin.x,
            px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
        )
        .width(px(popup_w))
        .max_size(px(popup_w), px(max_h))
        .padding(LogicalEdges::all(rt.theme.spacing.xs))
        .overflow_hidden();
    let rt_dis = Rc::clone(rt);
    let (pid, list, open_rows, focus_row) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let (pid, list) = ctx.open_floating_overlay(
            Some(rt.trigger),
            Some(rt.trigger),
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: rt.popup_side,
                align: rt.popup_align,
                offset: 4.0,
                margin: 6.0,
            }),
            true,
            lay,
            vis,
            Some(Box::new(move |_, win| {
                let open = rt_dis.state.borrow_mut().open.take().expect("open select");
                OverlayTransition::animate_exit_and_remove(
                    win,
                    open.list,
                    &rt_dis.theme,
                    overlay_dir(rt_dis.popup_side),
                );
                sync_select_open(win, &rt_dis, false);
            })),
        );
        let (_, vp) = ScrollArea::new()
            .always_visible(true)
            .layout(
                ls().column()
                    .width_percent(1.0)
                    .max_size(px(popup_w), px(max_h - 8.0)),
            )
            .mount(&mut ctx, list);
        let items_col = ctx.mount_box_plain(
            vp,
            ls().column()
                .width_percent(1.0)
                .padding(LogicalEdges::new(
                    px(0.0),
                    px(0.0),
                    rt.theme.spacing.sm,
                    px(0.0),
                ))
                .gap(px(0.0), px(2.0)),
        );
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, list, overlay_dir(rt.popup_side));
        }
        ctx.set_a11y(list, accesskit::Role::ListBox, "options", None);
        let mut open_rows = Vec::with_capacity(options.len());
        for (idx, opt) in options.iter().enumerate() {
            let is_sel = selected == Some(idx);
            let is_hi = idx == init_hi;
            let row_nodes = mount_option_row(&mut ctx, items_col, opt, is_sel, is_hi);
            let rt_pick = Rc::clone(rt);
            ctx.window
                .on_event(row_nodes.row, EventPhase::Target, move |ev, win| {
                    if is_activate(&ev.event) {
                        commit_select_option(&rt_pick, win, idx);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
            open_rows.push(row_nodes);
        }
        let count = options.len();
        let rt_key = Rc::clone(rt);
        ctx.window
            .on_event(list, EventPhase::Bubble, move |ev, win| {
                let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                else {
                    return Propagation::Continue;
                };
                let cur = rt_key
                    .state
                    .borrow()
                    .open
                    .as_ref()
                    .and_then(|o| o.highlighted)
                    .unwrap_or(0)
                    .min(count - 1);
                match key {
                    KeyCode::ArrowDown => {
                        set_select_highlight(&rt_key, win, (cur + 1) % count, true);
                        Propagation::Stop
                    }
                    KeyCode::ArrowUp => {
                        set_select_highlight(&rt_key, win, (cur + count - 1) % count, true);
                        Propagation::Stop
                    }
                    KeyCode::Home => {
                        set_select_highlight(&rt_key, win, 0, true);
                        Propagation::Stop
                    }
                    KeyCode::End => {
                        set_select_highlight(&rt_key, win, count - 1, true);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });
        let focus_row = open_rows[init_hi].row;
        (pid, list, open_rows, focus_row)
    };
    rt.state.borrow_mut().open = Some(SelectOpenState {
        list,
        pid,
        rows: open_rows,
        highlighted: Some(init_hi),
    });
    let _ = window.focus_node(focus_row, from_kb);
    sync_select_open(window, rt, true);
}

struct ComboboxOpenState {
    panel: NodeId,
    pid: PopupId,
    filtered_indices: Vec<usize>,
    rows: Vec<OptionRowNodes>,
    highlighted: Option<usize>,
}

struct ComboboxState {
    options: Vec<SelectOption>,
    selected: Option<usize>,
    disabled: bool,
    open: Option<ComboboxOpenState>,
}

struct ComboboxRt {
    placeholder: SmolStr,
    search_placeholder: SmolStr,
    empty_label: SmolStr,
    tone: SelectTone,
    min_w: f32,
    max_h: f32,
    popup_side: PopupSide,
    popup_align: PopupAlign,
    anim: bool,
    theme: Arc<Theme>,
    trigger: NodeId,
    trigger_icon_node: Option<NodeId>,
    label_node: Option<NodeId>,
    chevron_node: NodeId,
    on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    state: RefCell<ComboboxState>,
}

#[derive(Clone)]
pub struct ComboboxHandle {
    rt: Rc<ComboboxRt>,
}

impl ComboboxHandle {
    pub fn root(&self) -> NodeId {
        self.rt.trigger
    }

    pub fn selected(&self) -> Option<usize> {
        self.rt.state.borrow().selected
    }

    pub fn is_open(&self) -> bool {
        self.rt.state.borrow().open.is_some()
    }

    pub fn set_selected(
        &mut self,
        window: &mut Window,
        selected: Option<usize>,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let next = {
            let mut st = self.rt.state.borrow_mut();
            let clamped = selected.filter(|&i| i < st.options.len());
            if st.selected == clamped {
                return false;
            }
            st.selected = clamped;
            clamped
        };
        let st = self.rt.state.borrow();
        sync_trigger_display(
            window,
            self.rt.trigger,
            self.rt.label_node,
            self.rt.trigger_icon_node,
            &st.options,
            next,
            &self.rt.placeholder,
            theme,
        );
        true
    }

    pub fn set_options(
        &mut self,
        window: &mut Window,
        options: Vec<SelectOption>,
        selected: Option<usize>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.rt.trigger) {
            return;
        }
        if self.is_open() {
            let _ = self.close(window);
        }
        {
            let mut st = self.rt.state.borrow_mut();
            st.options = options;
            st.selected = selected.filter(|&i| i < st.options.len());
        }
        let st = self.rt.state.borrow();
        sync_trigger_display(
            window,
            self.rt.trigger,
            self.rt.label_node,
            self.rt.trigger_icon_node,
            &st.options,
            st.selected,
            &self.rt.placeholder,
            theme,
        );
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !window.is_alive(self.rt.trigger) {
            return false;
        }
        let pid = {
            let mut st = self.rt.state.borrow_mut();
            if st.disabled == disabled {
                return false;
            }
            st.disabled = disabled;
            st.open.as_ref().map(|o| o.pid)
        };
        if disabled && let Some(id) = pid {
            window.dismiss_overlay(id);
        }
        let open = self.rt.state.borrow().open.is_some();
        apply_trigger_style(window, self.rt.trigger, theme, self.rt.tone, open, disabled);
        true
    }

    pub fn open(&mut self, window: &mut Window, _kbd: bool) -> bool {
        let st = self.rt.state.borrow();
        if st.disabled || st.open.is_some() || st.options.is_empty() {
            return false;
        }
        drop(st);
        open_combobox_popup(&self.rt, window);
        true
    }

    pub fn close(&mut self, window: &mut Window) -> bool {
        let pid = self.rt.state.borrow().open.as_ref().map(|o| o.pid);
        match pid {
            Some(id) => window.dismiss_overlay(id),
            None => false,
        }
    }
}

widget_struct! {
    pub struct Combobox {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        search_placeholder: SmolStr = SmolStr::new_static("Filter options..."),
        empty_label: SmolStr = SmolStr::new_static("No matching options"),
        size: ControlSize = ControlSize::Sm,
        tone: SelectTone = SelectTone::Default,
        width: LogicalPx = px(200.0),
        popup_min_width: LogicalPx = px(240.0),
        max_popup_height: LogicalPx = px(320.0),
        popup_side: PopupSide = PopupSide::Bottom,
        popup_align: PopupAlign = PopupAlign::Start,
        leading_icon: Option<IconName> = None,
        tooltip: Option<SmolStr> = None,
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Option<usize> => selected: Option<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        into search_placeholder: SmolStr;
        into empty_label: SmolStr;
        const size: ControlSize;
        const tone: SelectTone;
        const width: LogicalPx;
        const popup_min_width: LogicalPx;
        const max_popup_height: LogicalPx;
        const popup_side: PopupSide;
        const popup_align: PopupAlign;
        const_some leading_icon: IconName;
        into_some tooltip: SmolStr;
        const animate_enter: bool;
    }
}

impl Combobox {
    mount_opt!(rc ComboboxHandle, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> ComboboxHandle {
        let p = ctx.theme.palette;
        let trigger = ctx.mount_box(
            parent,
            row_bar(self.size.height(), px(8.0), 6.0)
                .width(self.width)
                .justify_between()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(trigger, Some(tip.clone()));
        }
        let sel_opt = self.selected.and_then(|i| self.options.get(i));
        let sel = sel_opt.map(SelectOption::trigger_text);
        let cur = sel.clone().unwrap_or_else(|| self.placeholder.clone());
        let fg = if sel.is_some() {
            p.text_primary
        } else {
            p.text_muted
        };
        ctx.configure_interactive(
            trigger,
            accesskit::Role::ComboBox,
            cur.clone(),
            sel,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_expanded(trigger, Some(false));
        apply_trigger_style(
            ctx.window,
            trigger,
            &ctx.theme,
            self.tone,
            false,
            self.disabled,
        );
        let trigger_icon_node = self.leading_icon.map(|icon| {
            let lead = ctx.icon(trigger, icon, self.size.icon_size().px().0, p.text_muted);
            ctx.set_pointer_transparent(lead);
            lead
        });
        let mut label_ts = ctx.theme.text_style(self.size.text_role(), fg);
        label_ts.wrap = TextWrap::NoWrap;
        label_ts.overflow = TextOverflow::Ellipsis;
        label_ts.max_lines = Some(1);
        let label_node = ctx.mount_text_styled(
            trigger,
            cur,
            label_ts,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );
        ctx.set_pointer_transparent(label_node);
        let chevron_icon = chevron_for(self.popup_side, false);
        let chevron_node = ctx.icon(trigger, chevron_icon, IconSize::Xs.px().0, p.text_muted);
        ctx.set_pointer_transparent(chevron_node);
        let rt = Rc::new(ComboboxRt {
            placeholder: self.placeholder.clone(),
            search_placeholder: self.search_placeholder.clone(),
            empty_label: self.empty_label.clone(),
            tone: self.tone,
            min_w: self.width.0.max(self.popup_min_width.0),
            max_h: self.max_popup_height.0,
            popup_side: self.popup_side,
            popup_align: self.popup_align,
            anim: self.animate_enter,
            theme: Arc::clone(&ctx.theme),
            trigger,
            trigger_icon_node,
            label_node: Some(label_node),
            chevron_node,
            on_select,
            state: RefCell::new(ComboboxState {
                options: self.options.clone(),
                selected: self.selected.filter(|&i| i < self.options.len()),
                disabled: self.disabled,
                open: None,
            }),
        });
        let rt_click = Rc::clone(&rt);
        ctx.window
            .on_event(trigger, EventPhase::Target, move |ev, win| {
                if !is_activate(&ev.event) {
                    return Propagation::Continue;
                }
                if rt_click.state.borrow().disabled {
                    return Propagation::Stop;
                }
                open_combobox_popup(&rt_click, win);
                Propagation::Stop
            });
        ComboboxHandle { rt }
    }
}

fn sync_combo_open(win: &mut Window, rt: &ComboboxRt, open: bool) {
    win.set_a11y_expanded(rt.trigger, Some(open));
    let disabled = rt.state.borrow().disabled;
    apply_trigger_style(win, rt.trigger, &rt.theme, rt.tone, open, disabled);
    sync_trigger_chevron(win, rt.chevron_node, rt.popup_side, open, &rt.theme);
    win.mark_scene_dirty();
}

fn filter_option_indices(options: &[SelectOption], query: &str) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (0..options.len()).collect();
    }
    options
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            o.label.to_ascii_lowercase().contains(&q)
                || o.meta
                    .as_ref()
                    .is_some_and(|m| m.to_ascii_lowercase().contains(&q))
        })
        .map(|(i, _)| i)
        .collect()
}

fn populate_combobox_rows(
    rt: &Rc<ComboboxRt>,
    window: &mut Window,
    list_col: NodeId,
    query: &str,
) -> (Vec<usize>, Vec<OptionRowNodes>, Option<usize>) {
    let (options, selected) = {
        let st = rt.state.borrow();
        (st.options.clone(), st.selected)
    };
    let filtered = filter_option_indices(&options, query);
    let init_hi = selected
        .and_then(|s| filtered.iter().position(|&idx| idx == s))
        .or_else(|| (!filtered.is_empty()).then_some(0));
    window.clear_children(list_col);
    let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
    if filtered.is_empty() {
        EmptyState::new(rt.empty_label.clone())
            .icon(Some(IconName::Search))
            .mount(&mut ctx, list_col);
        return (filtered, Vec::new(), None);
    }
    let mut rows = Vec::with_capacity(filtered.len());
    for (vis_idx, &opt_idx) in filtered.iter().enumerate() {
        let is_sel = selected == Some(opt_idx);
        let is_hi = init_hi == Some(vis_idx);
        let row_nodes = mount_option_row(&mut ctx, list_col, &options[opt_idx], is_sel, is_hi);
        let rt_pick = Rc::clone(rt);
        ctx.window
            .on_event(row_nodes.row, EventPhase::Target, move |ev, win| {
                if is_activate(&ev.event) {
                    commit_combobox_option(&rt_pick, win, opt_idx);
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
        rows.push(row_nodes);
    }
    (filtered, rows, init_hi)
}

fn set_combobox_highlight(rt: &Rc<ComboboxRt>, win: &mut Window, next: usize) {
    let (prev_hi, selected, filtered) = {
        let mut st = rt.state.borrow_mut();
        let sel = st.selected;
        let open = st.open.as_mut().expect("open combobox");
        let prev = open.highlighted.expect("combobox highlight");
        if prev == next {
            return;
        }
        open.highlighted = Some(next);
        (prev, sel, open.filtered_indices.clone())
    };
    let st = rt.state.borrow();
    let open = st.open.as_ref().expect("open combobox");
    update_row_highlight(
        win,
        &rt.theme,
        &open.rows[prev_hi],
        selected == Some(filtered[prev_hi]),
        false,
    );
    update_row_highlight(
        win,
        &rt.theme,
        &open.rows[next],
        selected == Some(filtered[next]),
        true,
    );
}

fn commit_combobox_option(rt: &Rc<ComboboxRt>, window: &mut Window, idx: usize) {
    rt.state.borrow_mut().selected = Some(idx);
    {
        let st = rt.state.borrow();
        sync_trigger_display(
            window,
            rt.trigger,
            rt.label_node,
            rt.trigger_icon_node,
            &st.options,
            Some(idx),
            &rt.placeholder,
            &rt.theme,
        );
    }
    let pid = rt.state.borrow().open.as_ref().expect("open combobox").pid;
    window.dismiss_overlay(pid);
    if let Some(cb) = &rt.on_select {
        (cb.borrow_mut())(idx);
    }
}

fn open_combobox_popup(rt: &Rc<ComboboxRt>, window: &mut Window) {
    if rt.state.borrow().options.is_empty() {
        return;
    }
    let anchor = window.node_screen_rect(rt.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let vp_max_h = (window.viewport().height.0 - 16.0).max(120.0);
    let max_h = rt.max_h.min(vp_max_h).max(120.0);
    let vis = rt
        .theme
        .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
    let lay = ls()
        .column()
        .absolute()
        .inset_xy(
            anchor.origin.x,
            px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
        )
        .width(px(popup_w))
        .max_size(px(popup_w), px(max_h))
        .padding(LogicalEdges::all(rt.theme.spacing.xs))
        .gap(px(0.0), rt.theme.spacing.xs)
        .overflow_hidden();
    let rt_dis = Rc::clone(rt);
    let (pid, panel, list_col, search_text_node) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let (pid, panel) = ctx.open_floating_overlay(
            Some(rt.trigger),
            Some(rt.trigger),
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: rt.popup_side,
                align: rt.popup_align,
                offset: 4.0,
                margin: 6.0,
            }),
            true,
            lay,
            vis,
            Some(Box::new(move |_, win| {
                let open = rt_dis
                    .state
                    .borrow_mut()
                    .open
                    .take()
                    .expect("open combobox");
                OverlayTransition::animate_exit_and_remove(
                    win,
                    open.panel,
                    &rt_dis.theme,
                    overlay_dir(rt_dis.popup_side),
                );
                sync_combo_open(win, &rt_dis, false);
            })),
        );
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, panel, overlay_dir(rt.popup_side));
        }
        ctx.set_a11y(panel, accesskit::Role::ListBox, "searchable options", None);
        let search_handle = SearchInput::new("")
            .placeholder(rt.search_placeholder.clone())
            .size(ControlSize::Sm)
            .mount(&mut ctx, panel);
        let list_max_h = (max_h - 44.0).max(60.0);
        let (_, vp) = ScrollArea::new()
            .always_visible(true)
            .layout(
                ls().column()
                    .width_percent(1.0)
                    .max_size(px(popup_w), px(list_max_h)),
            )
            .mount(&mut ctx, panel);
        let list_col = ctx.mount_box_plain(
            vp,
            ls().column()
                .width_percent(1.0)
                .padding(LogicalEdges::new(
                    px(0.0),
                    px(0.0),
                    rt.theme.spacing.sm,
                    px(0.0),
                ))
                .gap(px(0.0), px(2.0)),
        );
        let st_node = search_handle.text_node();
        let clear_node = search_handle.clear_button();
        let query_cell = Rc::new(RefCell::new(String::new()));
        let qc_ed = Rc::clone(&query_cell);
        ctx.window.on_editor_change(st_node, move |next| {
            *qc_ed.borrow_mut() = next.to_owned();
        });
        let last_query = Rc::new(RefCell::new(String::new()));
        let qc_panel = Rc::clone(&query_cell);
        let lq_panel = Rc::clone(&last_query);
        let rt_panel = Rc::clone(rt);
        ctx.window
            .on_event(panel, EventPhase::Bubble, move |_, win| {
                sync_combobox_query(&rt_panel, win, list_col, st_node, &qc_panel, &lq_panel);
                Propagation::Continue
            });
        let qc_clear = Rc::clone(&query_cell);
        let lq_clear = Rc::clone(&last_query);
        let rt_clear = Rc::clone(rt);
        ctx.window
            .on_event(clear_node, EventPhase::Target, move |_, win| {
                sync_combobox_query(&rt_clear, win, list_col, st_node, &qc_clear, &lq_clear);
                Propagation::Continue
            });
        let qc_key = Rc::clone(&query_cell);
        let lq_key = Rc::clone(&last_query);
        let rt_key = Rc::clone(rt);
        ctx.window
            .on_event(st_node, EventPhase::Target, move |ev, win| {
                sync_combobox_query(&rt_key, win, list_col, st_node, &qc_key, &lq_key);
                let RoutedEvent::KeyDown { key, .. } = ev.event else {
                    return Propagation::Continue;
                };
                let (count, hi, commit_idx) = {
                    let st = rt_key.state.borrow();
                    let Some(open) = st.open.as_ref() else {
                        return Propagation::Continue;
                    };
                    let cnt = open.filtered_indices.len();
                    let h = open.highlighted.unwrap_or(0);
                    let real = open.filtered_indices.get(h).copied();
                    (cnt, h, real)
                };
                match key {
                    KeyCode::ArrowDown if count > 0 => {
                        set_combobox_highlight(&rt_key, win, (hi + 1) % count);
                        Propagation::Stop
                    }
                    KeyCode::ArrowUp if count > 0 => {
                        set_combobox_highlight(&rt_key, win, (hi + count - 1) % count);
                        Propagation::Stop
                    }
                    KeyCode::Enter => {
                        if let Some(idx) = commit_idx {
                            commit_combobox_option(&rt_key, win, idx);
                        }
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });
        (pid, panel, list_col, st_node)
    };
    let (filtered_indices, rows, highlighted) = populate_combobox_rows(rt, window, list_col, "");
    rt.state.borrow_mut().open = Some(ComboboxOpenState {
        panel,
        pid,
        filtered_indices,
        rows,
        highlighted,
    });
    let _ = window.focus_node(search_text_node, false);
    sync_combo_open(window, rt, true);
}

fn sync_combobox_query(
    rt: &Rc<ComboboxRt>,
    win: &mut Window,
    list_col: NodeId,
    st_node: NodeId,
    query_cell: &Rc<RefCell<String>>,
    last_query: &Rc<RefCell<String>>,
) {
    let editor_q = win.editor_text(st_node);
    if let Some(ref eq) = editor_q {
        let mut qc = query_cell.borrow_mut();
        if *qc != *eq {
            *qc = eq.clone();
        }
    }
    let cur_q = editor_q.unwrap_or_else(|| query_cell.borrow().clone());
    if *last_query.borrow() != cur_q {
        *last_query.borrow_mut() = cur_q.clone();
        let (filtered, rows, hi) = populate_combobox_rows(rt, win, list_col, &cur_q);
        let mut st = rt.state.borrow_mut();
        if let Some(open) = st.open.as_mut() {
            open.filtered_indices = filtered;
            open.rows = rows;
            open.highlighted = hi;
        }
    }
}
