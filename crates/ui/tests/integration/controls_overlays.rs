use std::{cell::Cell, rc::Rc, sync::Arc};

use ui::{
    controls::{
        button::ButtonTone,
        feedback::{ToastHost, ToastItem, ToastTone},
        menu::{ContextMenu, DropdownMenu, MenuEntry, MenuItem},
        overlay::{ConfirmDialog, HoverCard, ModalPreset, ModalShell, Popover},
        select::{Combobox, MultiCombobox, MultiSelect, Select, SelectOption, SelectTone},
        tooltip::Tooltip,
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{ControlSize, MarketColorScheme, Theme, ThemeConfig},
    tooltip::{TooltipContent, TooltipSource, TooltipStyle},
};

#[test]
fn portal_survival_modal_confirm_dialog_and_toast_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "overlays-portal",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let confirmed = Rc::new(Cell::new(0u32));
    let cancelled = Rc::new(Cell::new(0u32));
    let theme = Theme::dark();
    let (mut toasts, t1_id, modal, non_dism_dlg, dlg) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut toasts = ToastHost::mount(&mut ctx);
        assert!(toasts.is_empty());
        let t1_id = toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Info, "Msg 1")
                .detail("Details")
                .duration_s(1.0),
            &theme,
        );
        toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Success, "Msg 2"),
            &theme,
        );
        toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Warning, "Msg 3"),
            &theme,
        );
        toasts.push(
            ctx.window,
            ToastItem::new(ToastTone::Danger, "Msg 4"),
            &theme,
        );
        assert_eq!(toasts.len(), 3);

        let modal = ModalShell::new("Order Confirm")
            .subtitle("Verify fields")
            .preset(ModalPreset::Form)
            .width(px(320.0))
            .max_height(px(300.0))
            .show_footer(true)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let _ = (
            modal.id(),
            modal.scrim(),
            modal.panel(),
            modal.body(),
            modal.footer(),
        );

        let non_dism_dlg = ConfirmDialog::new("Locked")
            .dismissible(false)
            .show_confirm(false)
            .cancel_label("Back")
            .animate_enter(false)
            .mount_with(&mut ctx, || {}, || {}, None);

        let c = Rc::clone(&confirmed);
        let x = Rc::clone(&cancelled);
        let dlg = ConfirmDialog::new("Delete?")
            .description("Cannot undo")
            .confirm_label("Yes", ButtonTone::Danger)
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                move || c.set(c.get() + 1),
                move || x.set(x.get() + 1),
                None,
            );
        (toasts, t1_id, modal, non_dism_dlg, dlg)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let _ = toasts.root();
    {
        let w = app.window_mut(wid).expect("w");
        let root = w.root();
        w.clear_children(root);
        assert!(w.top_popup_root().is_some());
        let _ = toasts.dismiss(w, t1_id, &theme);
        toasts.tick(w, 10.0, &theme);
    }
    app.key_tap(wid, KeyCode::Escape, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("esc peel");
    {
        let w = app.window_mut(wid).expect("w");
        let _ = non_dism_dlg.dismiss(w);
        let _ = dlg.dismiss(w);
        let _ = modal.dismiss(w);
    }
    let _ = app.step_window(wid, 16.0).expect("dismissed");
    assert_eq!(confirmed.get(), 0);
    assert_eq!(cancelled.get(), 0);
    toasts.clear(app.window_mut(wid).expect("w"), &theme);

    assert_eq!(ModalPreset::Confirm.clamp_width(px(f32::NAN)), px(400.0));
    assert_eq!(ModalPreset::SplitPicker.clamp_width(px(800.0)), px(800.0));
    let (btn_conf, btn_canc) = (Rc::clone(&confirmed), Rc::clone(&cancelled));
    let dlg_ok = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("Confirm Action")
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                move || btn_conf.set(btn_conf.get() + 1),
                move || btn_canc.set(btn_canc.get() + 1),
                None,
            )
    };
    let _ = app.step_window(wid, 16.0).expect("dlg_ok layout");
    let ok_footer = dlg_ok.footer().expect("footer");
    let ok_btns = app.window(wid).expect("w").children(ok_footer);
    let ok_confirm_rect = app
        .window(wid)
        .expect("w")
        .node_rect(ok_btns[1])
        .expect("confirm rect");
    app.click(
        wid,
        ok_confirm_rect.center().x.0,
        ok_confirm_rect.center().y.0,
    );
    let _ = app.step_window(wid, 16.0).expect("confirm click");
    assert_eq!(confirmed.get(), 1);

    let (btn_conf2, btn_canc2) = (Rc::clone(&confirmed), Rc::clone(&cancelled));
    let dlg_cancel = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("Cancel Action")
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                move || btn_conf2.set(btn_conf2.get() + 1),
                move || btn_canc2.set(btn_canc2.get() + 1),
                None,
            )
    };
    let _ = app.step_window(wid, 16.0).expect("dlg_cancel layout");
    let cancel_footer = dlg_cancel.footer().expect("footer");
    let cancel_btns = app.window(wid).expect("w").children(cancel_footer);
    let cancel_rect = app
        .window(wid)
        .expect("w")
        .node_rect(cancel_btns[0])
        .expect("cancel rect");
    app.click(wid, cancel_rect.center().x.0, cancel_rect.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("cancel click");
    assert_eq!(cancelled.get(), 1);

    let scrim_modal = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ModalShell::new("Scrim Dismiss")
            .preset(ModalPreset::SplitPicker)
            .dismissible(true)
            .show_close_button(true)
            .animate_enter(false)
            .mount(&mut ctx, None)
    };
    let _ = app.step_window(wid, 16.0).expect("scrim modal");
    assert!(app.window(wid).expect("w").is_alive(scrim_modal.panel()));
    app.click(wid, 4.0, 4.0);
    let _ = app.step_window(wid, 16.0).expect("scrim click");
}

#[test]
fn select_combobox_multiselect_and_multicombobox_exhaustive() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "select-multi",
            LogicalSize::new(px(900.0), px(640.0)),
            ScaleFactor::new(1.5),
        )
        .expect("win");
    let theme: Arc<Theme> = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: false,
    });
    let opts: Vec<SelectOption> = (0..40)
        .map(|i| {
            SelectOption::new(format!("id-{i}"), format!("Venue #{i:02}"))
                .trigger_label(format!("V{i}"))
                .icon(IconName::Settings)
                .meta(format!("Tier-{}", i % 3))
        })
        .collect();
    let (mut sel, icon_sel, mut cb, mut ms, mut mc) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
        );
        let sel = Select::new(opts.clone(), Some(0))
            .placeholder("Choose")
            .tone(SelectTone::Ghost)
            .popup_min_width(px(180.0))
            .max_popup_height(px(220.0))
            .popup_side(PopupSide::Top)
            .popup_align(PopupAlign::End)
            .leading_icon(IconName::Search)
            .tooltip("Venue select")
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, root, |_| {});
        let icon_sel = Select::new(opts.clone(), Some(0))
            .icon_only_trigger(true)
            .fit_content(true)
            .size(ControlSize::Sm)
            .mount(&mut ctx, root);
        let cb = Combobox::new(opts.clone(), Some(0))
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, |_| {});
        let ms = MultiSelect::new(opts.clone(), vec![0, 1])
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(&mut ctx, root, |_| {});
        let mc = MultiCombobox::new(opts.clone(), vec![0, 1, 2])
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, |_| {});
        Select::new(Vec::new(), None)
            .disabled(true)
            .mount(&mut ctx, root);
        (sel, icon_sel, cb, ms, mc)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window(wid).expect("w");
        let wr = w.node_rect(sel.root()).expect("wr").size.width.0;
        let ir = w.node_rect(icon_sel.root()).expect("ir").size.width.0;
        assert!(ir < wr);
        assert_eq!(w.node_rect(ms.root()).expect("msr").size.height.0, 24.0);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel.open(w, true));
        assert!(sel.is_open());
    }
    let _ = app.step_window(wid, 16.0).expect("sel open");
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("sel nav");
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("sel choose");
    assert_eq!(sel.selected(), Some(opts.len() - 1));
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("sel click open");
    if let Some(panel) = app.window(wid).expect("w").top_popup_root() {
        let mut hit = None;
        let mut stack = vec![panel];
        while let Some(n) = stack.pop() {
            if let Some(r) = app.window(wid).expect("w").node_rect(n)
                && r.size.height.0 <= 36.0
                && r.size.height.0 >= 16.0
                && app
                    .window(wid)
                    .expect("w")
                    .children(n)
                    .iter()
                    .any(|c| app.window(wid).expect("w").text(*c).is_some())
            {
                hit = Some(r.center());
                break;
            }
            stack.extend(app.window(wid).expect("w").children(n));
        }
        if let Some(pt) = hit {
            app.click(wid, pt.x.0, pt.y.0);
            let _ = app.step_window(wid, 16.0).expect("sel row click");
        }
    }
    {
        let w = app.window_mut(wid).expect("w");
        let _ = sel.close(w);
        assert!(sel.set_selected(w, None, &theme));
        assert!(sel.set_selected(w, Some(2), &theme));
        sel.set_options(w, opts.clone(), Some(0), &theme);
        assert!(sel.set_disabled(w, true, &theme));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(mc.open(w, false));
        assert!(mc.is_open());
    }
    let _ = app.step_window(wid, 16.0).expect("mc open");
    if let Some(panel) = app.window(wid).expect("w").top_popup_root() {
        let mut stack = vec![panel];
        let mut search_node = None;
        while let Some(n) = stack.pop() {
            if app.window(wid).expect("w").editor(n).is_some() {
                search_node = Some(n);
                break;
            }
            stack.extend(app.window(wid).expect("w").children(n));
        }
        if let Some(sn) = search_node {
            app.window_mut(wid)
                .expect("w")
                .set_editor_text_undoable(sn, "Venue #0", true);
            let _ = app.step_window(wid, 16.0);
            app.window_mut(wid)
                .expect("w")
                .set_editor_text_undoable(sn, "", true);
            let _ = app.step_window(wid, 16.0);
        }
    }
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("mc enter");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(mc.toggle(w, 4, &theme));
        assert!(mc.set_selected(w, vec![0, 5], &theme));
        mc.set_options(w, opts.clone(), vec![1], &theme);
        assert!(ms.set_selected(w, vec![0, 1, 2], &theme));
        assert!(ms.toggle(w, 3, &theme));
        assert!(ms.select_all(w, &theme));
        assert!(ms.clear(w, &theme));
        assert!(ms.set_selected(w, vec![2, 1, 0, 2], &theme));
        assert!(ms.open(w, false));
        let _ = mc.close(w);
    }
    let _ = app.step_window(wid, 16.0).expect("ms open");
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("ms keys");
    let ms_r = app
        .window(wid)
        .expect("w")
        .node_rect(ms.root())
        .expect("ms rect");
    app.click(wid, ms_r.right().0 - 10.0, ms_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("ms clear click");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(ms.close(w) || !ms.is_open());
        assert!(cb.set_selected(w, Some(4), &theme));
        assert!(cb.set_selected(w, None, &theme));
        assert!(cb.open(w, false));
        assert!(cb.is_open());
    }
    let _ = app.step_window(wid, 16.0).expect("cb open");
    if let Some(panel) = app.window(wid).expect("w").top_popup_root() {
        let mut stack = vec![panel];
        let mut search_node = None;
        while let Some(n) = stack.pop() {
            if app.window(wid).expect("w").editor(n).is_some() {
                search_node = Some(n);
                break;
            }
            stack.extend(app.window(wid).expect("w").children(n));
        }
        if let Some(sn) = search_node {
            app.window_mut(wid)
                .expect("w")
                .set_editor_text_undoable(sn, "Venue #1", true);
            app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
            let _ = app.step_window(wid, 16.0);
            app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
            app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
            app.key_tap(wid, KeyCode::Home, Modifiers::empty());
            app.key_tap(wid, KeyCode::End, Modifiers::empty());
            app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
            let _ = app.step_window(wid, 16.0);
        }
    }
    {
        let w = app.window_mut(wid).expect("w");
        let _ = (cb.root(), cb.selected());
        cb.set_options(w, opts.clone(), Some(2), &theme);
        assert!(cb.set_disabled(w, true, &theme));
        let _ = ms.selected();
        let _ = ms.is_open();
        assert!(ms.select_all(w, &theme));
        assert!(ms.clear(w, &theme));
        ms.set_options(w, opts, vec![0], &theme);
        let _ = ms.set_disabled(w, true, &theme);
        let _ = (mc.root(), mc.selected());
        let _ = mc.select_all(w, &theme);
        let _ = mc.clear(w, &theme);
        let _ = mc.set_disabled(w, true, &theme);
        let _ = cb.close(w);
        let _ = ms.close(w);
    }
    let _ = app.step_window(wid, 16.0).expect("multi settle");
}

#[test]
fn dropdown_context_menu_popover_hover_card_and_tooltip_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "menus-popovers",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let triggered = Rc::new(Cell::new(0u32));
    let theme = Theme::dark();
    let (anchor, ctx_target, dd, ctx_menu, pop_once, mut pop, mut hc) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let anchor = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(32.0)),
            Default::default(),
        );
        let ctx_target = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(32.0)),
            Default::default(),
        );
        let c = Rc::clone(&triggered);
        let dd = DropdownMenu::new(vec![
            MenuEntry::Item(
                MenuItem::new("copy", "Copy")
                    .icon(IconName::Copy)
                    .shortcut("Ctrl+C")
                    .checked(true),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(MenuItem::new("del", "Delete").danger(true)),
            MenuEntry::Item(MenuItem::new("off", "Off").disabled(true)),
        ])
        .side(PopupSide::Bottom)
        .align(PopupAlign::Start)
        .min_width(px(180.0))
        .open(&mut ctx, anchor, move |_| c.set(c.get() + 1));

        let cm = ContextMenu::new(vec![MenuEntry::Item(MenuItem::new("close", "Close"))])
            .min_width(px(160.0));
        cm.attach(&mut ctx, ctx_target, |_| {});
        let ctx_menu = cm.open_at(&mut ctx, LogicalPoint::new(px(100.0), px(100.0)), |_| {});

        let pop_once = Popover::new()
            .width(px(180.0))
            .max_height(px(120.0))
            .padding(LogicalEdges::all(px(8.0)))
            .trap_focus(false)
            .animate_enter(false)
            .open_anchored(&mut ctx, anchor, |_, _| {}, None);
        let pop = Popover::new()
            .side(PopupSide::Bottom)
            .mount_persistent(&mut ctx, |_, _| {});
        let hc_spec = HoverCard::new().width(px(180.0)).animate_enter(false);
        hc_spec.attach(&mut ctx, ctx_target, |_, _| {});
        let hc_once = hc_spec.open_anchored(&mut ctx, anchor, |_, _| {});
        let _ = hc_once.root();
        hc_once.dismiss(ctx.window, &theme);
        let hc = hc_spec.mount_persistent(&mut ctx, |_, _| {});
        Tooltip::plain("Detailed info").attach(&mut ctx, anchor);
        Tooltip::plain("Secondary tip").attach(&mut ctx, ctx_target);
        (anchor, ctx_target, dd, ctx_menu, pop_once, pop, hc)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let rich_tip = TooltipSource::Static(TooltipContent::rich("r", vec![]));
    assert!(format!("{rich_tip:?}").starts_with("Static("));
    assert_eq!(
        format!("{:?}", TooltipSource::Dynamic(Rc::new(|| None))),
        "Dynamic(..)"
    );
    assert_eq!(TooltipSource::Static("hi".into()).static_text(), Some("hi"));
    assert!(
        TooltipContent::default()
            .with_tabular_nums(true)
            .tabular_nums
    );
    let anchor_c = app
        .window(wid)
        .expect("w")
        .node_rect(anchor)
        .expect("ar")
        .center();
    let target_c = app
        .window(wid)
        .expect("w")
        .node_rect(ctx_target)
        .expect("tr")
        .center();
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: anchor_c,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 500.0).expect("tooltip activate");
    {
        let w = app.window_mut(wid).expect("w");
        w.set_tooltip(anchor, Some("Updated tooltip".into()));
        w.set_tooltip_style(TooltipStyle {
            backdrop_blur: px(16.0),
            ..Default::default()
        });
    }
    let _ = app.step_window(wid, 16.0).expect("tooltip style update");
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: target_c,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app
        .step_window(wid, 16.0)
        .expect("warm hover + hovercard enter");
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("hovercard leave");
    {
        let w = app.window_mut(wid).expect("w");
        pop.show_anchored(w, anchor, &theme);
        hc.show_at_point(
            w,
            LogicalPoint::new(px(620.0), px(460.0)),
            Some(LogicalSize::new(px(140.0), px(80.0))),
            &theme,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("show");
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(10.0), px(10.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("pointer enter ignored");
    assert_eq!(triggered.get(), 0);
    let _ = (
        Popover::default(),
        HoverCard::default(),
        pop.root(),
        pop.is_visible(),
        pop_once.id(),
        pop_once.panel(),
        dd.id(),
        dd.panel(),
    );
    {
        let w = app.window_mut(wid).expect("w");
        let _ = pop_once.dismiss(w);
        let _ = ctx_menu.close(w);
        let _ = dd.close(w);
    }
    let dd2 = {
        let c = Rc::clone(&triggered);
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        DropdownMenu::new(vec![
            MenuEntry::Item(MenuItem::new("copy", "Copy")),
            MenuEntry::Item(MenuItem::new("del", "Delete")),
        ])
        .open(&mut ctx, anchor, move |_| c.set(c.get() + 1))
    };
    let _ = app.step_window(wid, 16.0).expect("dd2 layout");
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("dd2 keys");
    let first_dd_row = app.window(wid).expect("w").children(dd2.panel())[0];
    let dd_row_c = app
        .window(wid)
        .expect("w")
        .node_rect(first_dd_row)
        .expect("row rect")
        .center();
    app.click(wid, dd_row_c.x.0, dd_row_c.y.0);
    let _ = app.step_window(wid, 16.0).expect("dd2 click");
    assert_eq!(triggered.get(), 1);
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: target_c,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0);
    {
        let w = app.window_mut(wid).expect("w");
        pop.apply_theme(w, &theme);
        pop.hide(w, &theme);
        pop.unmount(w);
        hc.hide(w, &theme);
        hc.unmount(w);
        let _ = dd2.close(w);
    }
    let _ = app.step_window(wid, 16.0).expect("cleanup");
}
