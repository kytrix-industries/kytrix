use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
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
        surface::GlassOverlay,
    },
    math::{LogicalEdges, LogicalPx, px},
    resources::{ImageContent, ImageFit},
    style::{Cursor, NodeStateStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{NodeId, ScrollAxes},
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
    mount_opt!(rc NodeId, FnMut(usize));

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> NodeId {
        let p = ctx.theme.palette;
        let mut vis = match self.tone {
            SelectTone::Default => ctx
                .theme
                .surface_visual(SurfaceRole::Content)
                .with_border(px(1.0), p.content_border),
            SelectTone::Ghost => VisualStyle::default()
                .with_background(Color::TRANSPARENT)
                .with_radius(ctx.theme.radius.control),
        };
        if self.disabled {
            vis = vis.with_opacity(0.45);
        }
        let trigger_h = ctx.theme.density.control_height(self.size);
        let trigger_layout = if self.fit_content {
            let (pad_x, gap_x) = if self.icon_only_trigger {
                (px(6.0), px(4.0))
            } else {
                (ctx.theme.density.control_pad_x(self.size), px(5.0))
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
        let trigger = ctx.mount_box(parent, trigger_layout, vis);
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
        if !self.disabled {
            apply_trigger_style(ctx.window, trigger, &ctx.theme, self.tone, false);
        }
        let (trigger_icon_node, label_node) = if self.icon_only_trigger {
            let icon = sel_opt
                .and_then(|o| o.icon)
                .or(self.leading_icon)
                .unwrap_or(IconName::Activity);
            let icon_node = ctx.icon(trigger, icon, 13.0, fg);
            ctx.set_pointer_transparent(icon_node);
            (Some(icon_node), None)
        } else {
            if let Some(icon) = self.leading_icon {
                let lead = ctx.icon(trigger, icon, 12.0, p.text_muted);
                ctx.set_pointer_transparent(lead);
            }
            let mut label_ts = ctx.theme.text_style(TextRole::Body, fg);
            label_ts.font_size = ctx.theme.density.control_font_size(self.size);
            label_ts.wrap = TextWrap::NoWrap;
            label_ts.overflow = TextOverflow::Ellipsis;
            label_ts.max_lines = Some(1);
            let label_layout = if self.fit_content {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0))
            };
            let label_node = ctx.mount_text_styled(trigger, cur.clone(), label_ts, label_layout);
            ctx.set_pointer_transparent(label_node);
            (None, Some(label_node))
        };
        let chevron_icon = chevron_for(self.popup_side, false);
        let chevron_node = ctx.icon(trigger, chevron_icon, 11.0, p.text_muted);
        ctx.set_pointer_transparent(chevron_node);
        if !self.disabled {
            let min_w = if self.fit_content {
                self.popup_min_width.0
            } else {
                self.width.0.max(self.popup_min_width.0)
            };
            let rt = Rc::new(SelectRt {
                options: Arc::from(self.options.as_slice()),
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
                    selected: self.selected,
                    current_label: cur,
                    open: None,
                }),
            });
            ctx.window
                .on_event(trigger, EventPhase::Target, move |ev, win| {
                    if !is_activate(&ev.event) {
                        return Propagation::Continue;
                    }
                    if rt.state.borrow().open.is_some() {
                        dismiss_popup(&rt, win, true);
                    } else {
                        open_popup(&rt, win, matches!(ev.event, RoutedEvent::KeyDown { .. }));
                    }
                    Propagation::Stop
                });
        }
        trigger
    }
}

struct OpenRowNodes {
    row: NodeId,
    check_slot: NodeId,
    icon: Option<(NodeId, IconName)>,
    label: NodeId,
}

struct OpenPopup {
    list: NodeId,
    pid: PopupId,
    rows: Vec<OpenRowNodes>,
}

struct SelectState {
    selected: Option<usize>,
    current_label: SmolStr,
    open: Option<OpenPopup>,
}

struct SelectRt {
    options: Arc<[SelectOption]>,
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
) {
    let (p, m) = (theme.palette, theme.motion);
    match tone {
        SelectTone::Default => {
            let border = if open {
                (p.accent, p.accent, p.accent)
            } else {
                (
                    p.content_border,
                    p.text_muted.with_opacity(0.48),
                    p.accent_border,
                )
            };
            let _ = window.set_visual_style(
                trigger,
                theme
                    .surface_visual(SurfaceRole::Content)
                    .with_border(px(1.0), border.0),
            );
            window.set_state_style(
                trigger,
                NodeStateStyle::default()
                    .with_rest(st_b(p.content, border.0))
                    .with_hover(st_b(blend_over(p.hover_veil, p.content), border.1))
                    .with_pressed(st_b(blend_over(p.active_veil, p.content), border.2))
                    .with_focused(st_b(p.content, p.accent))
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
            let _ = window.set_visual_style(
                trigger,
                VisualStyle::default()
                    .with_background(rest)
                    .with_radius(theme.radius.control),
            );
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

fn sync_open(win: &mut Window, rt: &SelectRt, open: bool) {
    win.set_a11y_expanded(rt.trigger, Some(open));
    apply_trigger_style(win, rt.trigger, &rt.theme, rt.tone, open);
    let icon = chevron_for(rt.popup_side, open);
    let img = Icon::new(icon).size(px(11.0)).rasterize(win.scale());
    win.set_image(
        rt.chevron_node,
        ImageContent::new(icon.resource_id(), img)
            .with_fit(ImageFit::Contain)
            .with_tint(rt.theme.palette.text_muted),
    );
    win.mark_scene_dirty();
}

fn open_popup(rt: &Rc<SelectRt>, window: &mut Window, from_kb: bool) {
    if rt.options.is_empty() {
        return;
    }
    let selected = rt.state.borrow().selected;
    let anchor = window.node_screen_rect(rt.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let vp_max_h = (window.viewport().height.0 - 16.0).max(80.0);
    let max_h = rt.max_h.min(vp_max_h).max(80.0);
    let init_y = match rt.popup_side {
        PopupSide::Top => (anchor.origin.y.0 - 4.0).max(0.0),
        _ => anchor.origin.y.0 + anchor.size.height.0 + 4.0,
    };
    let root = window.root();
    let (list, pid, focus_row, open_rows) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let list = GlassOverlay::new()
            .layout(
                ls().column()
                    .absolute()
                    .inset_xy(anchor.origin.x, px(init_y))
                    .width(px(popup_w))
                    .max_size(px(popup_w), px(max_h))
                    .padding(LogicalEdges::all(px(4.0)))
                    .gap(px(0.0), px(2.0))
                    .overflow_scroll(),
            )
            .z_index(160)
            .mount(&mut ctx, root);
        ctx.enable_scroll(list, ScrollAxes::Vertical);
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, list, overlay_dir(rt.popup_side));
        }
        ctx.set_a11y(list, accesskit::Role::ListBox, "options", None);
        ctx.set_popup_root(list, true);
        let p = ctx.theme.palette;
        let mut open_rows = Vec::with_capacity(rt.options.len());
        let mut row_ids = Vec::with_capacity(rt.options.len());
        for (idx, opt) in rt.options.iter().enumerate() {
            let is_sel = selected == Some(idx);
            let bg = if is_sel {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let row = ctx.box_bg(
                list,
                row_bar(ctx.theme.density.row_height, px(8.0), 6.0)
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                bg,
                ctx.theme.radius.control,
            );
            row_ids.push(row);
            ctx.configure_interactive(
                row,
                accesskit::Role::ListBoxOption,
                opt.label.clone(),
                None,
                false,
                Cursor::Pointer,
            );
            ctx.set_a11y_selected(row, Some(is_sel));
            attach_row_motion(&mut ctx, row, bg, false);
            let rt_pick = Rc::clone(rt);
            ctx.window
                .on_event(row, EventPhase::Target, move |ev, win| {
                    if is_activate(&ev.event) {
                        select_option(&rt_pick, win, idx, true);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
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
                let check = ctx.icon(check_slot, IconName::Check, 12.0, p.accent);
                ctx.set_pointer_transparent(check);
            }
            let icon = opt.icon.map(|icon_name| {
                let icon_node = ctx.icon(
                    row,
                    icon_name,
                    13.0,
                    if is_sel { p.accent } else { p.text_secondary },
                );
                ctx.set_pointer_transparent(icon_node);
                (icon_node, icon_name)
            });
            let label = ctx.mount_ellipsis(
                row,
                opt.label.clone(),
                TextRole::Body,
                if is_sel { p.accent } else { p.text_primary },
            );
            if let Some(meta) = &opt.meta {
                let mut ms = ctx.theme.text_style(TextRole::Micro, p.text_muted);
                (ms.wrap, ms.max_lines) = (TextWrap::NoWrap, Some(1));
                let mn = ctx.mount_text_styled(row, meta.clone(), ms, ls().flex_shrink(0.0));
                ctx.set_pointer_transparent(mn);
            }
            open_rows.push(OpenRowNodes {
                row,
                check_slot,
                icon,
                label,
            });
        }
        let (rt_key, count, focus_row) = (
            Rc::clone(rt),
            rt.options.len(),
            row_ids[selected.unwrap_or(0).min(row_ids.len() - 1)],
        );
        ctx.window
            .on_event(list, EventPhase::Bubble, move |ev, win| {
                let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                else {
                    return Propagation::Continue;
                };
                let cur = rt_key.state.borrow().selected.unwrap_or(0).min(count - 1);
                let next = match key {
                    KeyCode::ArrowDown => (cur + 1) % count,
                    KeyCode::ArrowUp => (cur + count - 1) % count,
                    _ => return Propagation::Continue,
                };
                select_option(&rt_key, win, next, false);
                let _ = win.focus_node(row_ids[next], true);
                Propagation::Stop
            });
        let rt_dis = Rc::clone(rt);
        let pid = ctx.window.open_owned_popup(
            list,
            rt.trigger,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: rt.popup_side,
                align: rt.popup_align,
                offset: 4.0,
                margin: 6.0,
            }),
            Some(Box::new(move |_, win| dismiss_popup(&rt_dis, win, false))),
        );
        (list, pid, focus_row, open_rows)
    };
    rt.state.borrow_mut().open = Some(OpenPopup {
        list,
        pid,
        rows: open_rows,
    });
    let _ = window.focus_node(focus_row, from_kb);
    sync_open(window, rt, true);
}

fn sync_open_row_selection(
    window: &mut Window,
    theme: &Arc<Theme>,
    rows: &[OpenRowNodes],
    prev: Option<usize>,
    next: usize,
) {
    let p = theme.palette;
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    for (idx, selected) in [(prev, false), (Some(next), true)] {
        let Some(i) = idx else {
            continue;
        };
        let r = &rows[i];
        let bg = if selected {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        };
        ctx.set_visual_style(
            r.row,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.control),
        );
        ctx.set_a11y_selected(r.row, Some(selected));
        attach_row_motion(&mut ctx, r.row, bg, false);
        ctx.window
            .set_text_color(r.label, if selected { p.accent } else { p.text_primary });
        ctx.clear_children(r.check_slot);
        if selected {
            let check = ctx.icon(r.check_slot, IconName::Check, 12.0, p.accent);
            ctx.set_pointer_transparent(check);
        }
        if let Some((icon_node, icon_name)) = r.icon {
            Icon::new(icon_name).size(px(13.0)).update_node(
                ctx.window,
                icon_node,
                if selected { p.accent } else { p.text_secondary },
            );
        }
    }
}

fn select_option(rt: &Rc<SelectRt>, window: &mut Window, idx: usize, close: bool) {
    let label = rt.options[idx].trigger_text();
    let (prev_idx, prev_label) = {
        let mut st = rt.state.borrow_mut();
        let prev_idx = st.selected;
        st.selected = Some(idx);
        let prev_label = std::mem::replace(&mut st.current_label, label.clone());
        (prev_idx, prev_label)
    };
    if let Some(label_node) = rt.label_node {
        let mut c = window
            .text_content(label_node)
            .cloned()
            .expect("live select label");
        (c.text, c.version) = (label.clone(), c.version.wrapping_add(1));
        c.style_override.as_mut().expect("select label style").color =
            rt.theme.palette.text_primary;
        window.set_text_content(label_node, c);
    }
    if let Some(icon_node) = rt.trigger_icon_node
        && let Some(icon_name) = rt.options[idx].icon
    {
        Icon::new(icon_name).size(px(13.0)).update_node(
            window,
            icon_node,
            rt.theme.palette.text_primary,
        );
    }
    window.set_a11y_value(rt.trigger, Some(label.clone()));
    if window.a11y_label(rt.trigger) == Some(prev_label.as_str()) {
        window.set_a11y_label(rt.trigger, label);
    }
    if close {
        dismiss_popup(rt, window, true);
    } else {
        let st = rt.state.borrow();
        let open = st.open.as_ref().expect("open select popup");
        sync_open_row_selection(window, &rt.theme, &open.rows, prev_idx, idx);
    }
    if let Some(cb) = &rt.on_select {
        (cb.borrow_mut())(idx);
    }
}

fn dismiss_popup(rt: &Rc<SelectRt>, window: &mut Window, discard: bool) {
    let open = rt
        .state
        .borrow_mut()
        .open
        .take()
        .expect("open select popup");
    if discard {
        window.discard_popup(open.pid);
    }
    OverlayTransition::animate_exit_and_remove(
        window,
        open.list,
        &rt.theme,
        overlay_dir(rt.popup_side),
    );
    sync_open(window, rt, false);
}
