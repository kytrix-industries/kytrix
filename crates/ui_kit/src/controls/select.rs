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
    resources::{ImageContent, ImageFit},
    style::{Cursor, NodeStateStyle},
    text::shaper::TextWrap,
    tree::{DirtyFlags, NodeId},
};

use crate::{
    kit::{
        context::{UiContext, ls, row_bar},
        icon::{Icon, IconName},
        interactive::{OverlayDirection, OverlayTransition, attach_row_motion, is_activate, st_b},
        surface::GlassOverlay,
    },
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
};

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SelectOption { meta: Option<SmolStr> = None }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters { into_some meta: SmolStr; }
}

widget_struct! {
    pub struct Select {
        placeholder: SmolStr = SmolStr::new_static("Select..."),
        size: ControlSize = ControlSize::Sm,
        width: LogicalPx = px(140.0),
        popup_min_width: LogicalPx = px(0.0),
        disabled: bool = false,
        animate_enter: bool = true,
    }
    new(options: Vec<SelectOption> => options: Vec<SelectOption> = options, selected: Option<usize> => selected: Option<usize> = selected)
    setters {
        const disabled: bool;
        into placeholder: SmolStr;
        const size: ControlSize;
        const width: LogicalPx;
        const popup_min_width: LogicalPx;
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
        let mut vis = ctx
            .theme
            .surface_visual(SurfaceRole::Content)
            .with_border(px(1.0), p.content_border);
        if self.disabled {
            vis = vis.with_opacity(0.45);
        }
        let trigger = ctx.mount_box(
            parent,
            row_bar(ctx.theme.density.control_height(self.size), px(8.0), 6.0)
                .width(self.width)
                .justify_between()
                .overflow_hidden(),
            vis,
        );
        let sel = self
            .selected
            .and_then(|i| self.options.get(i))
            .map(|o| o.label.clone());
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
        if !self.disabled {
            apply_trigger_style(ctx.window, trigger, &ctx.theme, false);
        }
        let label_node = ctx.mount_ellipsis(trigger, cur.clone(), TextRole::Body, fg);
        let chevron_node = ctx.icon(trigger, IconName::ChevronDown, 11.0, p.text_muted);
        ctx.set_pointer_transparent(chevron_node);
        if !self.disabled {
            let rt = Rc::new(SelectRt {
                options: Arc::from(self.options.as_slice()),
                min_w: self.width.0.max(self.popup_min_width.0),
                anim: self.animate_enter,
                theme: Arc::clone(&ctx.theme),
                trigger,
                label_node,
                chevron_node,
                on_select,
                state: RefCell::new((self.selected, cur, None)),
            });
            ctx.window
                .interaction
                .on_event(trigger, EventPhase::Target, move |ev, win| {
                    if !is_activate(&ev.event) {
                        return Propagation::Continue;
                    }
                    if rt.state.borrow().2.is_some() {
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

struct SelectRt {
    options: Arc<[SelectOption]>,
    min_w: f32,
    anim: bool,
    theme: Arc<Theme>,
    trigger: NodeId,
    label_node: NodeId,
    chevron_node: NodeId,
    on_select: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    state: RefCell<(Option<usize>, SmolStr, Option<(NodeId, PopupId)>)>,
}

fn apply_trigger_style(window: &mut Window, trigger: NodeId, theme: &Theme, open: bool) {
    let (p, m) = (theme.palette, theme.motion);
    let border = if open {
        (p.accent, p.accent, p.accent)
    } else {
        (
            p.content_border,
            p.text_muted.with_opacity(0.48),
            p.accent_border,
        )
    };
    let _ = window.tree.set_visual_style(
        trigger,
        Arc::new(
            theme
                .surface_visual(SurfaceRole::Content)
                .with_border(px(1.0), border.0),
        ),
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

fn sync_open(win: &mut Window, rt: &SelectRt, open: bool) {
    apply_trigger_style(win, rt.trigger, &rt.theme, open);
    let icon = if open {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    let img = Icon::new(icon).size(px(11.0)).rasterize(win.scale);
    win.images.insert(
        rt.chevron_node,
        ImageContent::new(icon.resource_id(), img)
            .with_fit(ImageFit::Contain)
            .with_tint(rt.theme.palette.text_muted),
    );
    win.tree.mark_dirty(rt.chevron_node, DirtyFlags::PAINT);
    win.mark_scene_dirty();
}

fn open_popup(rt: &Rc<SelectRt>, window: &mut Window, from_kb: bool) {
    if rt.options.is_empty() {
        return;
    }
    let selected = rt.state.borrow().0;
    let anchor = window.node_screen_rect(rt.trigger);
    let popup_w = rt.min_w.max(anchor.size.width.0);
    let max_h = (window.viewport.height.0 - 16.0).max(80.0);
    let root = window.tree.root();
    let (list, pid, focus_row) = {
        let mut ctx = UiContext::new(window, Arc::clone(&rt.theme));
        let list = GlassOverlay::new()
            .layout(
                ls().absolute()
                    .inset_xy(
                        anchor.origin.x,
                        px(anchor.origin.y.0 + anchor.size.height.0 + 4.0),
                    )
                    .width(px(popup_w))
                    .max_size(px(popup_w), px(max_h))
                    .padding(LogicalEdges::all(px(4.0)))
                    .gap(px(0.0), px(2.0))
                    .overflow_hidden(),
            )
            .z_index(160)
            .mount(&mut ctx, root);
        if rt.anim {
            OverlayTransition::animate_enter(&mut ctx, list, OverlayDirection::FromTop);
        }
        ctx.set_a11y(list, accesskit::Role::ListBox, "options", None);
        ctx.window
            .tree
            .rare_mut(list)
            .expect("live select list")
            .is_popup_root = true;
        let p = ctx.theme.palette;
        let mut rows = Vec::with_capacity(rt.options.len());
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
                    .justify_between()
                    .overflow_hidden(),
                bg,
                ctx.theme.radius.control,
            );
            rows.push(row);
            ctx.configure_interactive(
                row,
                accesskit::Role::ListBoxOption,
                opt.label.clone(),
                None,
                false,
                Cursor::Pointer,
            );
            attach_row_motion(&mut ctx, row, bg, false);
            let rt_pick = Rc::clone(rt);
            ctx.window
                .interaction
                .on_event(row, EventPhase::Target, move |ev, win| {
                    if is_activate(&ev.event) {
                        select_option(&rt_pick, win, idx, true);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
            ctx.mount_ellipsis(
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
        }
        let (rt_key, count, focus_row) = (
            Rc::clone(rt),
            rt.options.len(),
            rows[selected.unwrap_or(0).min(rows.len() - 1)],
        );
        ctx.window
            .interaction
            .on_event(list, EventPhase::Bubble, move |ev, win| {
                let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                else {
                    return Propagation::Continue;
                };
                let cur = rt_key.state.borrow().0.unwrap_or(0).min(count - 1);
                let next = match key {
                    KeyCode::ArrowDown => (cur + 1) % count,
                    KeyCode::ArrowUp => (cur + count - 1) % count,
                    _ => return Propagation::Continue,
                };
                select_option(&rt_key, win, next, false);
                win.interaction.focus.focus(&win.tree, rows[next], true);
                Propagation::Stop
            });
        let rt_dis = Rc::clone(rt);
        let pid = ctx.window.interaction.popups.open_owned(
            list,
            rt.trigger,
            PopupKind::Popover,
            Some(PopupPlacement {
                anchor,
                side: PopupSide::Bottom,
                offset: 4.0,
                margin: 6.0,
            }),
            Some(Box::new(move |_, win| dismiss_popup(&rt_dis, win, false))),
        );
        (list, pid, focus_row)
    };
    rt.state.borrow_mut().2 = Some((list, pid));
    window
        .interaction
        .focus
        .focus(&window.tree, focus_row, from_kb);
    sync_open(window, rt, true);
}

fn select_option(rt: &Rc<SelectRt>, window: &mut Window, idx: usize, close: bool) {
    let label = rt.options[idx].label.clone();
    let prev = {
        let mut st = rt.state.borrow_mut();
        st.0 = Some(idx);
        std::mem::replace(&mut st.1, label.clone())
    };
    let mut c = window
        .texts
        .get(rt.label_node)
        .cloned()
        .expect("live select label");
    (c.text, c.version) = (label.clone(), c.version.wrapping_add(1));
    c.style_override.as_mut().expect("select label style").color = rt.theme.palette.text_primary;
    window.texts.set(rt.label_node, c);
    window
        .tree
        .mark_dirty(rt.label_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
    let rare = window
        .tree
        .rare_mut(rt.trigger)
        .expect("live select trigger");
    rare.a11y_value = Some(label.clone());
    if rare.a11y_label.as_ref() == Some(&prev) {
        rare.a11y_label = Some(label);
    }
    if close {
        dismiss_popup(rt, window, true);
    }
    if let Some(cb) = &rt.on_select {
        (cb.borrow_mut())(idx);
    }
}

fn dismiss_popup(rt: &Rc<SelectRt>, window: &mut Window, discard: bool) {
    let (list, pid) = rt.state.borrow_mut().2.take().expect("open select popup");
    if discard {
        window.interaction.popups.discard(pid);
    }
    OverlayTransition::animate_exit_and_remove(window, list, &rt.theme, OverlayDirection::FromTop);
    sync_open(window, rt, false);
}
