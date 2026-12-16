use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    controls::forms::Kbd,
    event::{KeyCode, PointerButton},
    interaction::{
        EventPhase, PopupAlign, PopupId, PopupKind, PopupPlacement, PopupSide, Propagation,
        RoutedEvent,
    },
    kit::{
        context::{UiContext, ls, row_bar},
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition, attach_row_motion, is_activate},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, px},
    style::{Cursor, VisualStyle},
    theme::{IconSize, OverlaySurfaceRole, TextRole},
    tree::{FocusPolicy, NodeId},
};

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct MenuItem {
        icon: Option<IconName> = None,
        shortcut: Option<SmolStr> = None,
        danger: bool = false,
        disabled: bool = false,
        checked: Option<bool> = None,
    }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const_some icon: IconName;
        into_some shortcut: SmolStr;
        const danger: bool;
        const disabled: bool;
        const_some checked: bool;
    }
}

#[derive(Clone, Debug)]
pub enum MenuEntry {
    Item(MenuItem),
    Divider,
}

#[derive(Clone, Copy, Debug)]
pub struct MenuHandle {
    pid: PopupId,
    panel: NodeId,
}

impl MenuHandle {
    pub const fn id(&self) -> PopupId {
        self.pid
    }

    pub const fn panel(&self) -> NodeId {
        self.panel
    }

    pub fn close(&self, window: &mut Window) -> bool {
        window.dismiss_overlay(self.pid)
    }
}

#[allow(clippy::too_many_arguments)]
fn mount_menu_popup(
    ctx: &mut UiContext<'_>,
    owner: Option<NodeId>,
    anchor_node: Option<NodeId>,
    placement: PopupPlacement,
    min_width: LogicalPx,
    entries: &[MenuEntry],
    from_kb: bool,
    on_select: Rc<RefCell<dyn FnMut(SmolStr)>>,
) -> MenuHandle {
    let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
    let vis = ctx
        .theme
        .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
    let lay = ls()
        .column()
        .absolute()
        .inset_xy(placement.anchor.origin.x, placement.anchor.origin.y)
        .min_width(min_width)
        .padding(LogicalEdges::all(sp.xs))
        .gap(px(0.0), px(2.0));
    let theme = Arc::clone(&ctx.theme);
    let dir = match placement.side {
        PopupSide::Top => OverlayDirection::FromBottom,
        _ => OverlayDirection::FromTop,
    };
    let panel_slot: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
    let panel_ref = Rc::clone(&panel_slot);
    let (pid, panel) = ctx.open_floating_overlay(
        owner,
        anchor_node,
        PopupKind::Popover,
        Some(placement),
        true,
        lay,
        vis,
        Some(Box::new(move |_, win| {
            let n = panel_ref.get().expect("menu panel");
            OverlayTransition::animate_exit_and_remove(win, n, &theme, dir);
        })),
    );
    panel_slot.set(Some(panel));
    OverlayTransition::animate_enter(ctx, panel, dir);
    ctx.set_a11y(panel, accesskit::Role::Menu, "menu", None);
    ctx.set_focusable(panel, FocusPolicy::PointerOnly);

    let mut focusable_rows: Vec<(NodeId, SmolStr)> = Vec::new();
    for entry in entries {
        match entry {
            MenuEntry::Divider => {
                Separator::horizontal().margin(px(2.0)).mount(ctx, panel);
            }
            MenuEntry::Item(item) => {
                let fg = if item.danger {
                    p.danger
                } else {
                    p.text_primary
                };
                let mut row_vis = VisualStyle::default().with_radius(ctx.theme.radius.base);
                if item.disabled {
                    row_vis = row_vis.with_opacity(0.45);
                }
                let row = ctx.mount_box(
                    panel,
                    row_bar(ctx.theme.chrome.row_height, sp.sm, sp.sm.0).flex_shrink(0.0),
                    row_vis,
                );
                ctx.configure_interactive(
                    row,
                    accesskit::Role::MenuItem,
                    item.label.clone(),
                    None,
                    item.disabled,
                    Cursor::Pointer,
                );
                attach_row_motion(ctx, row, Color::TRANSPARENT, item.disabled);
                if let Some(checked) = item.checked {
                    let check_slot = ctx.mount_box_plain(
                        row,
                        ls().row()
                            .size(IconSize::Xs.px(), IconSize::Xs.px())
                            .align_center()
                            .justify_center()
                            .flex_shrink(0.0),
                    );
                    ctx.set_pointer_transparent(check_slot);
                    if checked {
                        let ck =
                            ctx.icon(check_slot, IconName::Check, IconSize::Xs.px().0, p.accent);
                        ctx.set_pointer_transparent(ck);
                    }
                }
                if let Some(ic) = item.icon {
                    let ic_col = if item.danger {
                        p.danger
                    } else {
                        p.text_secondary
                    };
                    let ic_node = ctx.icon(row, ic, IconSize::Sm.px().0, ic_col);
                    ctx.set_pointer_transparent(ic_node);
                }
                let lbl = ctx.mount_ellipsis(row, item.label.clone(), TextRole::ControlLabel, fg);
                let _ = lbl;
                if let Some(sc) = &item.shortcut {
                    let kb = Kbd::new(sc.clone()).mount(ctx, row);
                    ctx.set_pointer_transparent(kb);
                }
                if !item.disabled {
                    let cb = Rc::clone(&on_select);
                    let id = item.id.clone();
                    ctx.window
                        .on_event(row, EventPhase::Target, move |ev, win| {
                            if is_activate(&ev.event) {
                                win.dismiss_overlay(pid);
                                (cb.borrow_mut())(id.clone());
                                Propagation::Stop
                            } else {
                                Propagation::Continue
                            }
                        });
                    focusable_rows.push((row, item.id.clone()));
                }
            }
        }
    }
    if let Some((first_row, _)) = focusable_rows.first() {
        let first_row = *first_row;
        let count = focusable_rows.len();
        let hi_idx = Rc::new(Cell::new(from_kb.then_some(0usize)));
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let hi_idx = Rc::clone(&hi_idx);
            let rows = focusable_rows.clone();
            ctx.window.on_event(panel, phase, move |ev, win| {
                let RoutedEvent::KeyDown {
                    key, repeat: false, ..
                } = ev.event
                else {
                    return Propagation::Continue;
                };
                let idx = match (hi_idx.get(), key) {
                    (None, KeyCode::ArrowDown | KeyCode::Home) => 0,
                    (None, KeyCode::ArrowUp | KeyCode::End) => count - 1,
                    (None, KeyCode::Enter | KeyCode::Space) => return Propagation::Stop,
                    (Some(cur), KeyCode::ArrowDown) => (cur.min(count - 1) + 1) % count,
                    (Some(cur), KeyCode::ArrowUp) => (cur.min(count - 1) + count - 1) % count,
                    (Some(_), KeyCode::Home) => 0,
                    (Some(_), KeyCode::End) => count - 1,
                    _ => return Propagation::Continue,
                };
                hi_idx.set(Some(idx));
                let _ = win.focus_node(rows[idx].0, true);
                Propagation::Stop
            });
        }
        if from_kb {
            let _ = ctx.window.focus_node(first_row, true);
        } else {
            let _ = ctx.window.focus_node(panel, false);
        }
    } else {
        let _ = ctx.window.focus_node(panel, false);
    }
    MenuHandle { pid, panel }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct DropdownMenu {
        side: PopupSide = PopupSide::Bottom,
        align: PopupAlign = PopupAlign::Start,
        min_width: LogicalPx = px(180.0),
    }
    new(items: Vec<MenuEntry> => items: Vec<MenuEntry> = items)
    setters {
        const side: PopupSide;
        const align: PopupAlign;
        const min_width: LogicalPx;
    }
}

impl DropdownMenu {
    pub fn open(
        &self,
        ctx: &mut UiContext<'_>,
        anchor: NodeId,
        on_select: impl FnMut(SmolStr) + 'static,
    ) -> MenuHandle {
        let anchor_rect = ctx.window.node_screen_rect(anchor);
        let placement = PopupPlacement {
            anchor: anchor_rect,
            side: self.side,
            align: self.align,
            offset: 4.0,
            margin: 8.0,
        };
        let from_kb = ctx.window.focus_visible();
        mount_menu_popup(
            ctx,
            Some(anchor),
            Some(anchor),
            placement,
            self.min_width,
            &self.items,
            from_kb,
            Rc::new(RefCell::new(on_select)),
        )
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct ContextMenu {
        min_width: LogicalPx = px(180.0),
    }
    new(items: Vec<MenuEntry> => items: Vec<MenuEntry> = items)
    setters {
        const min_width: LogicalPx;
    }
}

impl ContextMenu {
    pub fn open_at(
        &self,
        ctx: &mut UiContext<'_>,
        position: LogicalPoint,
        on_select: impl FnMut(SmolStr) + 'static,
    ) -> MenuHandle {
        let placement = PopupPlacement {
            anchor: LogicalRect::new(position.x, position.y, px(0.0), px(0.0)),
            side: PopupSide::Bottom,
            align: PopupAlign::Start,
            offset: 2.0,
            margin: 8.0,
        };
        mount_menu_popup(
            ctx,
            None,
            None,
            placement,
            self.min_width,
            &self.items,
            false,
            Rc::new(RefCell::new(on_select)),
        )
    }

    pub fn attach(
        &self,
        ctx: &mut UiContext<'_>,
        target: NodeId,
        on_select: impl FnMut(SmolStr) + 'static,
    ) {
        let items = self.items.clone();
        let min_width = self.min_width;
        let theme = Arc::clone(&ctx.theme);
        let cb: Rc<RefCell<dyn FnMut(SmolStr)>> = Rc::new(RefCell::new(on_select));
        ctx.window
            .on_event(target, EventPhase::Target, move |ev, win| {
                if let RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Secondary,
                    ..
                } = ev.event
                {
                    let placement = PopupPlacement {
                        anchor: LogicalRect::new(position.x, position.y, px(0.0), px(0.0)),
                        side: PopupSide::Bottom,
                        align: PopupAlign::Start,
                        offset: 2.0,
                        margin: 8.0,
                    };
                    let mut inner_ctx = UiContext::new(win, Arc::clone(&theme));
                    mount_menu_popup(
                        &mut inner_ctx,
                        None,
                        None,
                        placement,
                        min_width,
                        &items,
                        false,
                        Rc::clone(&cb),
                    );
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
    }
}
