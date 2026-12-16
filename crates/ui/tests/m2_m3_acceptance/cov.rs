use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    chart::{BarInstance, ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    controls::{
        button::{
            Button, ButtonTone, IconButton, IconButtonStyle, IconTintColors, SegmentedControl,
            SegmentedOption,
        },
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, RatioBar, ToastHost, ToastItem,
            ToastTone,
        },
        forms::{FormField, SectionCard, SettingRow},
        input::{NumberInput, SearchInput, SecretInput, TextInput},
        menu::{ContextMenu, DropdownMenu, MenuEntry, MenuItem},
        navigation::ScrollArea,
        overlay::{ConfirmDialog, HoverCard, ModalPreset, ModalShell, Popover},
        pane::{FloatingCanvasToolbar, PaneFooter, PaneHeader, PaneToolbar},
        select::{Combobox, Select, SelectOption},
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, RadioCard, RadioGroup, RadioOption, Switch},
        tooltip::Tooltip,
        virtual_list::{VirtualList, VirtualListModel},
    },
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    kit::{context::UiContext, icon::IconName},
    math::{Affine2D, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2, px},
    resources::{ResourceManager, decode_image_bytes},
    style::{LayoutStyle, VisualStyle},
    text::shaper::TextShaper,
    theme::{ControlSize, TextRole, Theme},
    tooltip::TooltipContent,
    tree::{ChartNodeId, NodeId, ScrollAxes, WindowId},
};

fn center_of(app: &HeadlessApp, win: WindowId, node: NodeId) -> LogicalPoint {
    let r = app.window(win).unwrap().node_rect(node).unwrap();
    LogicalPoint::new(
        px(r.origin.x.0 + r.size.width.0 * 0.5),
        px(r.origin.y.0 + r.size.height.0 * 0.5),
    )
}

#[test]
fn m3_controls_full_handle_and_branch_coverage() {
    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "cov-controls",
            LogicalSize::new(px(1200.0), px(1200.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let cb_hits = Rc::new(Cell::new(0usize));
    let ch1 = Rc::clone(&cb_hits);
    let ch2 = Rc::clone(&cb_hits);
    let ch3 = Rc::clone(&cb_hits);
    let ch4 = Rc::clone(&cb_hits);
    let num_vals = Rc::new(RefCell::new(Vec::<Option<f64>>::new()));
    let nv1 = Rc::clone(&num_vals);
    let nv2 = Rc::clone(&num_vals);

    let (
        mut btn_h,
        mut ib_h,
        mut seg_h,
        mut tab_h,
        badge_h,
        banner_h,
        ratio_h,
        mut toast_h,
        mut field_h,
        mut ti_h,
        mut srch_h,
        mut sec_h,
        mut num_h,
        mut sel_h,
        cb_h,
        sw_h,
        rg_h,
        sa_h,
        scroll_vp,
        hover_btn,
        tip_btn,
        menu_btn,
    ) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .fill()
                .gap(px(0.0), px(6.0))
                .padding(LogicalEdges::all(px(12.0))),
            VisualStyle::default(),
        );

        let btn = Button::new("Action").mount_with(&mut ctx, col, move || ch1.set(ch1.get() + 1));
        let ib = IconButton::new(IconName::Settings, "Gear")
            .style(IconButtonStyle::Surface)
            .mount_with(&mut ctx, col, move || ch2.set(ch2.get() + 1));
        let _ = IconTintColors::danger(&theme);
        let _ = IconTintColors::accent(&theme);

        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, col);
        let tab = TabBar::new(vec![TabItem::new("t1", "T1")], 0).mount(&mut ctx, col);

        let badge = Badge::new("B").tone(BadgeTone::Info).mount(&mut ctx, col);
        let banner = AlertBanner::new("Info", AlertTone::Info).mount(&mut ctx, col);
        let ratio = RatioBar::new(0.5).mount(&mut ctx, col);
        let th = ToastHost::mount(&mut ctx);

        let _empty_card = SectionCard::default().mount(&mut ctx, col);
        let _plain_row = SettingRow::new("Plain").mount(&mut ctx, col);
        let (field, _) = FormField::new("Field")
            .mount_with(&mut ctx, col, |c, s| Button::new("Inner").mount(c, s));
        let _ptb = PaneToolbar::default()
            .bottom_divider(false)
            .mount(&mut ctx, col);
        let _pftr = PaneFooter::default()
            .top_divider(false)
            .mount(&mut ctx, col);
        let _phdr = PaneHeader::default().mount(&mut ctx, col);
        let _fct = FloatingCanvasToolbar::default().mount(&mut ctx, col);

        let ti = TextInput::new("hello").mount(&mut ctx, col);
        let srch = SearchInput::new("q").mount_with(&mut ctx, col, |_| {}, |_| {});
        let sec = SecretInput::new("pw").mount_with(&mut ctx, col, |_| {}, |_| {});
        let num = NumberInput::new(5.0)
            .min(0.0)
            .max(20.0)
            .step(2.0)
            .precision(1)
            .mount_with(
                &mut ctx,
                col,
                move |v| nv1.borrow_mut().push(v),
                move |v| nv2.borrow_mut().push(v),
            );
        let _num_plain = NumberInput::new(1.0)
            .show_stepper(false)
            .step(-1.0)
            .mount(&mut ctx, col);

        let sel = Select::new(
            vec![
                SelectOption::new("o0", "Zero").icon(IconName::Activity),
                SelectOption::new("o1", "One").icon(IconName::Settings),
            ],
            Some(0),
        )
        .animate_enter(false)
        .mount(&mut ctx, col);

        let cb = Checkbox::new("C", CheckState::Unchecked).mount_with(&mut ctx, col, || {});
        let sw = Switch::new(false).mount_with(&mut ctx, col, || {});
        let rg = RadioGroup::new(
            vec![
                RadioOption::new("r0", "Zero"),
                RadioOption::new("r1", "Disabled").disabled(true),
                RadioOption::new("r2", "Two"),
            ],
            Some(0),
        )
        .horizontal(true)
        .mount_with(&mut ctx, col, move |_| ch3.set(ch3.get() + 1));
        let _rc = RadioCard::new("RC").mount_with(&mut ctx, col, move || ch4.set(ch4.get() + 1));

        let sa_h = ScrollArea::default()
            .layout(
                LayoutStyle::default()
                    .size(px(160.0), px(80.0))
                    .flex_shrink(0.0),
            )
            .axes(ScrollAxes::Both)
            .mount(&mut ctx, col);
        let vp = sa_h.viewport();
        let row = ctx.mount_box(
            vp,
            LayoutStyle::default()
                .row()
                .size(px(400.0), px(220.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.mount_text(
            row,
            "WideTall",
            TextRole::Body,
            theme.palette.text_primary,
            LayoutStyle::default(),
        );

        let hbtn = Button::new("HoverTarget").mount(&mut ctx, col);
        HoverCard::default()
            .animate_enter(false)
            .attach(&mut ctx, hbtn.root(), |c, panel| {
                Button::new("InCard").mount(c, panel);
            });
        let tbtn = Button::new("TipTarget").mount(&mut ctx, col);
        Tooltip::rich(TooltipContent::plain("Rich tip"))
            .tabular_nums(true)
            .attach(&mut ctx, tbtn.root());
        Tooltip::attach_dynamic(&mut ctx, hbtn.root(), || Some(TooltipContent::plain("Dyn")));
        let mbtn = Button::new("MenuTarget").mount(&mut ctx, col);

        (
            btn,
            ib,
            seg,
            tab,
            badge,
            banner,
            ratio,
            th,
            field,
            ti,
            srch,
            sec,
            num,
            sel,
            cb,
            sw,
            rg,
            sa_h,
            vp,
            hbtn.root(),
            tbtn.root(),
            mbtn.root(),
        )
    };
    app.step_window(win, 16.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        let _ = (
            btn_h.label_node(),
            btn_h.tone(),
            btn_h.active(),
            btn_h.disabled(),
            btn_h.loading(),
            ib_h.icon_node(),
            ib_h.disabled(),
            ib_h.loading(),
            ib_h.active(),
            ib_h.icon(),
            ib_h.nodes(),
            seg_h.disabled(),
            tab_h.disabled(),
            badge_h.tone(),
            banner_h.tone(),
            ratio_h.up_ratio(),
            toast_h.root(),
            toast_h.is_empty(),
            field_h.root(),
            ti_h.disabled(),
            ti_h.invalid(),
            ti_h.loading(),
            srch_h.root(),
            srch_h.disabled(),
            srch_h.invalid(),
            srch_h.loading(),
            sec_h.disabled(),
            sec_h.invalid(),
            sec_h.loading(),
            num_h.root(),
            num_h.text_node(),
            num_h.disabled(),
            num_h.invalid(),
            num_h.loading(),
            sel_h.selected(),
            sel_h.is_open(),
            cb_h.disabled(),
            sw_h.disabled(),
            rg_h.root(),
            rg_h.selected(),
            rg_h.disabled(),
        );
        let mut cb_mut = cb_h;
        let mut sw_mut = sw_h;
        assert!(cb_mut.set_disabled(w, true, &theme));
        assert!(cb_mut.set_disabled(w, false, &theme));
        assert!(sw_mut.set_disabled(w, true, &theme));
        assert!(sw_mut.set_disabled(w, false, &theme));
        let root_n = w.root();
        let mut xs_ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = Checkbox::new("XsCb", CheckState::Unchecked)
            .size(ControlSize::Xs)
            .mount_with(&mut xs_ctx, root_n, || {});
        let _ = Switch::new(false)
            .size(ControlSize::Xs)
            .mount_with(&mut xs_ctx, root_n, || {});
        let _ = RadioGroup::new(vec![RadioOption::new("x", "Xs")], Some(0))
            .size(ControlSize::Xs)
            .mount(&mut xs_ctx, root_n);
        let _ = RadioGroup::new(vec![RadioOption::new("d", "Dis")], None)
            .disabled(true)
            .mount(&mut xs_ctx, root_n);

        assert!(btn_h.set_loading(w, true, &theme));
        assert!(btn_h.set_loading(w, false, &theme));
        assert!(btn_h.set_tone(w, ButtonTone::Danger, &theme));
        assert!(btn_h.set_active(w, true, &theme));
        assert!(btn_h.set_disabled(w, true, &theme));
        assert!(!btn_h.set_disabled(w, true, &theme));

        assert!(ib_h.set_loading(w, true, &theme));
        assert!(ib_h.set_loading(w, false, &theme));
        assert!(ib_h.set_tone(w, ButtonTone::Primary, &theme));
        assert!(ib_h.set_active(w, true, &theme));
        assert!(ib_h.set_disabled(w, true, &theme));

        assert!(seg_h.set_selected(w, 99, &theme));
        assert!(!seg_h.set_selected(w, 99, &theme));
        assert!(seg_h.set_disabled(w, true, &theme));
        assert!(!seg_h.set_disabled(w, true, &theme));
        assert!(tab_h.set_disabled(w, true, &theme));
        assert!(!tab_h.set_disabled(w, true, &theme));

        field_h.set_helper(w, Some(SmolStr::new_static("Helper")), &theme);
        field_h.set_helper(w, None, &theme);

        assert!(ti_h.set_value(w, "world", false));
        assert!(ti_h.set_invalid(w, true, &theme));
        assert!(ti_h.set_loading(w, true, &theme));
        assert!(ti_h.set_disabled(w, true, &theme));
        assert!(!ti_h.set_disabled(w, true, &theme));

        assert!(srch_h.set_invalid(w, true, &theme));
        assert!(srch_h.set_loading(w, true, &theme));
        assert!(srch_h.set_disabled(w, true, &theme));
        srch_h.focus(w);

        assert!(sec_h.set_value(w, "pw2", false));
        sec_h.focus(w);

        assert!(sel_h.set_selected(w, Some(1), &theme));
        sel_h.set_options(
            w,
            vec![
                SelectOption::new("n0", "NewZero"),
                SelectOption::new("n1", "NewOne"),
            ],
            Some(0),
            &theme,
        );
        assert!(sel_h.open(w, true));
        assert!(sel_h.close(w));
        assert!(sel_h.set_disabled(w, true, &theme));
        assert!(!sel_h.open(w, false));

        Tooltip::clear(w, tbtn_target_node(tip_btn));
    }

    let num_children = app.window(win).unwrap().children(num_h.root());
    let stepper_wrap = *num_children.last().unwrap();
    let stepper_btns = app.window(win).unwrap().children(stepper_wrap);
    let dec_pt = center_of(&app, win, stepper_btns[0]);
    let inc_pt = center_of(&app, win, stepper_btns[1]);
    app.click(win, inc_pt.x.0, inc_pt.y.0);
    app.click(win, dec_pt.x.0, dec_pt.y.0);
    {
        let w = app.window_mut(win).unwrap();
        assert!(num_h.set_value(w, "abc", true));
        assert!(num_h.set_disabled(w, true, &theme));
        assert!(num_h.set_value(w, "12", true));
        assert!(num_h.set_disabled(w, false, &theme));
        num_h.focus(w);
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!num_vals.borrow().is_empty());

    let rg_items = app.window(win).unwrap().children(rg_h.root());
    let rg2_pt = center_of(&app, win, rg_items[2]);
    app.click(win, rg2_pt.x.0, rg2_pt.y.0);
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    assert!(cb_hits.get() >= 1);

    let tid = {
        let w = app.window_mut(win).unwrap();
        toast_h.push(
            w,
            ToastItem::new(ToastTone::Success, "Expiring").duration_s(0.5),
            &theme,
        )
    };
    app.step_window(win, 16.0).unwrap();
    let toast_card = *app
        .window(win)
        .unwrap()
        .children(toast_h.root())
        .last()
        .unwrap();
    let toast_close = *app
        .window(win)
        .unwrap()
        .children(toast_card)
        .last()
        .unwrap();
    let tc_pt = center_of(&app, win, toast_close);
    app.click(win, tc_pt.x.0, tc_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        let _ = toast_h.push(
            w,
            ToastItem::new(ToastTone::Warning, "Timed").duration_s(0.2),
            &theme,
        );
        let now = w.clock_s();
        toast_h.tick(w, now + 1.0, &theme);
        let _ = toast_h.push(w, ToastItem::new(ToastTone::Info, "Stay"), &theme);
        toast_h.clear(w, &theme);
        let _ = tid;
    }

    let (vt_pt, ht_pt) = {
        let w = app.window(win).unwrap();
        let v_hit = sa_h.vertical_scrollbar().unwrap().hit_target();
        let h_hit = sa_h.horizontal_scrollbar().unwrap().hit_target();
        let vr = w.node_motion(v_hit).rect_override().unwrap();
        let hr = w.node_motion(h_hit).rect_override().unwrap();
        (
            LogicalPoint::new(px(vr[0] + vr[2] * 0.5), px(vr[1] + vr[3] * 0.5)),
            LogicalPoint::new(px(hr[0] + hr[2] * 0.5), px(hr[1] + hr[3] * 0.5)),
        )
    };
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: vt_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: vt_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(vt_pt.x, px(vt_pt.y.0 + 18.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(vt_pt.x, px(vt_pt.y.0 + 18.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: ht_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(ht_pt.x.0 + 20.0), ht_pt.y),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(ht_pt.x.0 + 20.0), ht_pt.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(2.0), px(2.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(app.window(win).unwrap().scroll_offset(scroll_vp).y.0 > 0.0);

    let hb_pt = center_of(&app, win, hover_btn);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: hb_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(2.0), px(2.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 160.0).unwrap();

    let (pop_h, mut menu_h, modal_split, confirm_info, ctx_menu_h, hover_card_h) =
        {
            let w = app.window_mut(win).unwrap();
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let pop = Popover::default()
                .side(PopupSide::Top)
                .max_height(px(120.0))
                .open_anchored(&mut ctx, menu_btn, |_, _| {}, None);
            let mh = DropdownMenu::new(vec![
                MenuEntry::Item(MenuItem::new("m1", "First")),
                MenuEntry::Item(MenuItem::new("m2", "Second")),
            ])
            .side(PopupSide::Top)
            .open(&mut ctx, menu_btn, |_| {});
            let cm = ContextMenu::new(vec![MenuEntry::Item(MenuItem::new("c1", "CtxItem"))])
                .open_at(&mut ctx, LogicalPoint::new(px(40.0), px(40.0)), |_| {});
            let hc =
                HoverCard::new()
                    .animate_enter(false)
                    .open_anchored(&mut ctx, menu_btn, |_, _| {});
            let _ = hc.root();
            let ms = ModalShell::new("Split")
                .preset(ModalPreset::SplitPicker)
                .width(px(820.0))
                .max_height(px(300.0))
                .show_close_button(false)
                .dismissible(false)
                .animate_enter(false)
                .mount(&mut ctx, None);
            let ci = ConfirmDialog::new("InfoOnly")
                .show_confirm(false)
                .animate_enter(false)
                .mount_with(&mut ctx, || {}, || {}, None);
            let _ = (pop.id(), mh.id());
            (pop, mh, ms, ci, cm, hc)
        };
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        ctx_menu_h.close(w);
        hover_card_h.dismiss(w, &theme);
        menu_h.close(w);
        pop_h.dismiss(w);
        confirm_info.dismiss(w);
        modal_split.dismiss(w);
        let _ = &mut menu_h;
    }

    let mut combo_h = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        Combobox::new(
            vec![
                SelectOption::new("c0", "Alpha").icon(IconName::Activity),
                SelectOption::new("c1", "Beta"),
            ],
            None,
        )
        .animate_enter(false)
        .mount(&mut ctx, root)
    };
    app.step_window(win, 16.0).unwrap();
    let combo_pt = center_of(&app, win, combo_h.root());
    app.click(win, combo_pt.x.0, combo_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    assert!(combo_h.is_open());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyB,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some(SmolStr::new_static("b")),
        },
    );
    app.step_window(win, 16.0).unwrap();
    let combo_panel = app.window(win).unwrap().top_popup_root().unwrap();
    let combo_search = app.window(win).unwrap().first_child(combo_panel).unwrap();
    let combo_clear = *app
        .window(win)
        .unwrap()
        .children(combo_search)
        .last()
        .unwrap();
    let clear_btn_node = app.window(win).unwrap().first_child(combo_clear).unwrap();
    let cc_pt = center_of(&app, win, clear_btn_node);
    app.click(win, cc_pt.x.0, cc_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyZ,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some(SmolStr::new_static("zzz")),
        },
    );
    app.step_window(win, 16.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.close(w));
    }
    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.open(w, false));
    }
    app.step_window(win, 16.0).unwrap();
    let combo_panel2 = app.window(win).unwrap().top_popup_root().unwrap();
    let combo_scroll = app.window(win).unwrap().children(combo_panel2)[1];
    let combo_vp = app.window(win).unwrap().first_child(combo_scroll).unwrap();
    let combo_col = app.window(win).unwrap().first_child(combo_vp).unwrap();
    let first_row = app.window(win).unwrap().first_child(combo_col).unwrap();
    let fr_pt = center_of(&app, win, first_row);
    app.click(win, fr_pt.x.0, fr_pt.y.0);
    app.step_window(win, 16.0).unwrap();

    let _ = sec_h.root();
    {
        let w = app.window_mut(win).unwrap();
        let _ = num_h.value(w);
        let mut num_mut = num_h;
        assert!(num_mut.set_value(w, "8.0", false));
    }
}

fn tbtn_target_node(n: NodeId) -> NodeId {
    n
}

#[test]
fn m3_core_math_color_style_window_and_reactive_coverage() {
    let rgba = Color::rgba8(128, 64, 32, 200);
    assert!(rgba.alpha() > 0.7);

    let mut p = px(4.0);
    p += px(2.0);
    assert_eq!((-p).min(px(1.0)), px(-6.0));
    let sf = ScaleFactor::default();
    assert_eq!(sf.factor(), 1.0);
    assert!(LogicalSize::new(px(0.0), px(10.0)).is_empty());
    let aff = Affine2D::default();
    let rr = aff.transform_rect(LogicalRect::new(px(1.0), px(2.0), px(3.0), px(4.0)));
    assert_eq!(rr.size.width, px(3.0));
    assert!(Affine2D::scale(0.0, 1.0).inverse().is_none());

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "cov-core",
            LogicalSize::new(px(600.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (_a, b, anim_node, anim_h, sig_id) = {
        let (w, rt) = app.window_and_reactive_mut(win).unwrap();
        w.set_title("Updated Title");
        assert_eq!(w.title(), "Updated Title");
        let _id = w.id();
        assert_eq!(w.frame_index(), 0);
        assert!(w.live_node_count() >= 2);
        let root = w.root();
        let a = w
            .create_box(
                root,
                LayoutStyle::default().size(px(100.0), px(100.0)),
                VisualStyle::default()
                    .with_backdrop_blur(px(-1.0))
                    .with_opacity(f32::NAN),
            )
            .unwrap();
        let b = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.reparent(b, a).unwrap();
        assert_eq!(w.parent(b), Some(a));
        assert!(w.layout_style(b).is_some());
        assert!(!w.is_popup_root(b));
        assert_eq!(w.open_overlay_count(), 0);
        assert!(w.pointer_capture().is_none());
        assert!(!w.is_a11y_active());
        assert_eq!(w.last_a11y_update_nodes(), 0);

        let mut chart = ChartContent::default();
        chart
            .layers
            .push(ChartLayer::Bars(vec![BarInstance::volume_bar(
                20.0,
                6.0,
                10.0,
                40.0,
                Color::hex(0x22C58B),
            )]));
        chart.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(2.0), px(2.0)),
                    LogicalPoint::new(px(40.0), px(20.0)),
                    LogicalPoint::new(px(80.0), px(10.0)),
                ],
                px(2.0),
                Color::hex(0x60A5FA),
            )
            .with_dash(4.0, 2.0)
            .closed(true),
        ));
        let _chart_n = w
            .create_chart(
                root,
                ChartNodeId(901),
                LayoutStyle::default().size(px(100.0), px(60.0)),
                VisualStyle::default(),
                chart,
            )
            .unwrap();

        let ah = w.animate_scalar(
            Some(a),
            PropertyKind::TranslateX,
            0.0,
            50.0,
            TransitionCurve::Timed {
                duration_s: 0.5,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        let _ = w.animation_value(ah);
        w.cancel_animation(ah);
        w.clear_motion_property(a, PropertyKind::TranslateX);
        let _ = SpringConfig::default();

        let gate = rt.create_signal(true);
        let dep_a = rt.create_signal(1i32);
        let dep_b = rt.create_signal(2i32);
        assert!(rt.is_signal_alive(gate.id()));
        let child_scope = rt.create_scope(None);
        rt.create_effect(w, Some(child_scope), move |rt, _| {
            if *rt.read(gate).unwrap() {
                let _ = rt.read(dep_a);
            } else {
                let _ = rt.read(dep_b);
            }
        });
        rt.batch(|rt| {
            rt.write(gate, false);
        });
        rt.dispose_scope(child_scope);

        let sig = rt.create_signal(1i32);
        let sig_clone = sig;
        assert_eq!(sig, sig_clone);
        let _sid = sig.id();
        let tx = rt.tx();
        tx.write(sig, 10);
        tx.update(sig, |v| {
            *v += 1;
            true
        });
        assert!(tx.has_pending());
        let mut shaper = TextShaper::new();
        let _ = w.flush_layout(&mut shaper);

        let _ = PopupPlacement {
            anchor: LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            side: PopupSide::Bottom,
            align: PopupAlign::Start,
            offset: 2.0,
            margin: 4.0,
        };
        let _ = Vec2::ONE;
        (a, b, a, ah, sig.id())
    };
    let _ = (b, anim_node, anim_h, sig_id);
    let img = app.render_to_image(win, 16.0).unwrap();
    let tmp_png = std::env::temp_dir().join("kytrix_cov_m3_tmp.png");
    img.save_png(&tmp_png).unwrap();
    let png_bytes = std::fs::read(&tmp_png).unwrap();
    let _ = std::fs::remove_file(&tmp_png);
    let decoded = decode_image_bytes(&png_bytes).unwrap();
    let mut rm = ResourceManager::new(64);
    let svg_id = rm
        .load_svg_sync(bytes::Bytes::from_static(
            b"<svg viewBox=\"0 0 16 16\"><path d=\"M2 2h12v12H2z\"/></svg>",
        ))
        .unwrap();
    let _ = rm.svg_raster(svg_id, 16, 16);
    let _ = rm.register_decoded_image(decoded);
    let _ = rm.eviction_count();

    let _default_app = HeadlessApp::default();
    app.resize_window(
        win,
        LogicalSize::new(px(640.0), px(420.0)),
        ScaleFactor::new(1.25),
    );
    let _ = app.scroll(win, 10.0, 10.0, 0.0, 10.0);
    let _ = app.dump_dom(win);
    let _ = app.window_scale(win);
    let _ = app.focused_node(win);
    let _ = app.focus_visible(win);
    let _ = app.focus_trap_depth(win);
    let _ = app.active_focus_trap(win);
    let _ = app.open_overlay_count(win);
    let _ = app.has_open_popups(win);
    let _ = app.top_popup_root(win);
    let _ = app.portal_root(win);
    let _ = app.active_tooltip(win);
    let _ = app.scroll_offset(win, b);
    let _ = app.scroll_viewport(win, b);
    let _ = app.scroll_content_size(win, b);
}

#[test]
fn m3_controls_100_percent_branches() {
    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "cov-controls-100",
            LogicalSize::new(px(1200.0), px(1200.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    assert_eq!(ModalPreset::Confirm.default_width(), px(400.0));
    assert_eq!(ModalPreset::Confirm.clamp_width(px(10.0)), px(400.0));
    assert_eq!(ModalPreset::Form.clamp_width(px(f32::NAN)), px(560.0));

    let hc_card = Rc::new(Cell::new(None::<NodeId>));
    let hc_card_ref = Rc::clone(&hc_card);
    let search_events = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let se1 = Rc::clone(&search_events);
    let se2 = Rc::clone(&search_events);
    let rc_clicks = Rc::new(Cell::new(0usize));
    let rcc = Rc::clone(&rc_clicks);

    let (
        mut btn_ico,
        btn_dis,
        mut ib_tint,
        mut seg_h,
        mut toast_h,
        mut field_h,
        mut ti_h,
        mut srch_h,
        mut sec_h,
        mut num_h,
        num_empty_h,
        mut sel_h,
        mut combo_h,
        combo_dis_h,
        mut cb_h,
        mut sw_h,
        mut rg_h,
        rc_h,
        hc_trig,
        ctx_trig,
        scroll_outer,
    ) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .fill()
                .gap(px(0.0), px(6.0))
                .padding(LogicalEdges::all(px(12.0))),
            VisualStyle::default(),
        );

        let b_ico = Button::new("Icons")
            .leading_icon(IconName::Plus)
            .trailing_icon(IconName::ChevronDown)
            .tabular(true)
            .loading(true)
            .mount_with(&mut ctx, col, || {});
        let b_dis = Button::new("Blocked")
            .disabled(true)
            .mount_with(&mut ctx, col, || {});
        let ib_t = IconButton::new(IconName::Info, "Tint")
            .style(IconButtonStyle::TintOnly)
            .active(true)
            .loading(true)
            .mount(&mut ctx, col);
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon("s0", IconName::Activity, "Act"),
                SegmentedOption::new("s1", "Two"),
            ],
            0,
        )
        .disabled(true)
        .mount_with(&mut ctx, col, |_| {});

        let _ = ProgressBar::new(0.4)
            .tone(BadgeTone::Success)
            .mount(&mut ctx, col);
        let th = ToastHost::mount(&mut ctx);

        let _sc_t = SectionCard::new().title("TitleOnly").mount(&mut ctx, col);
        let _sc_d = SectionCard::new()
            .description("DescOnly")
            .mount(&mut ctx, col);
        let ff = FormField::new("ErrField")
            .error("InitErr")
            .mount(&mut ctx, col);

        let ti = TextInput::new("ti").mount(&mut ctx, col);
        let srch = SearchInput::new("init")
            .size(ControlSize::Xs)
            .loading(true)
            .mount_with(
                &mut ctx,
                col,
                move |s| se1.borrow_mut().push(s),
                move |s| se2.borrow_mut().push(s),
            );
        let sec = SecretInput::new("plain").masked(false).mount(&mut ctx, col);
        let num = NumberInput::new(f64::NAN)
            .size(ControlSize::Xs)
            .min(0.0)
            .max(10.0)
            .mount(&mut ctx, col);
        let num_e =
            NumberInput::new(10.0)
                .min(5.0)
                .max(20.0)
                .mount_with(&mut ctx, col, |_| {}, |_| {});

        let sel = Select::new(
            vec![
                SelectOption::new("0", "Zero"),
                SelectOption::new("1", "One"),
            ],
            Some(0),
        )
        .animate_enter(false)
        .mount(&mut ctx, col);
        let combo = Combobox::new(
            vec![
                SelectOption::new("0", "Alpha"),
                SelectOption::new("1", "Beta"),
            ],
            None,
        )
        .leading_icon(IconName::Search)
        .placeholder("Pick...")
        .animate_enter(true)
        .mount(&mut ctx, col);
        let combo_d = Combobox::new(vec![SelectOption::new("0", "Disabled")], None)
            .disabled(true)
            .mount(&mut ctx, col);

        let _ = TabBar::new(vec![TabItem::new("a", "A")], 0)
            .disabled(true)
            .mount(&mut ctx, col);

        let cb = Checkbox::new("DisCb", CheckState::Unchecked)
            .disabled(true)
            .mount_with(&mut ctx, col, || {});
        let sw = Switch::new(false)
            .disabled(true)
            .mount_with(&mut ctx, col, || {});
        let rg = RadioGroup::new(
            vec![RadioOption::new("a", "A"), RadioOption::new("b", "B")],
            Some(0),
        )
        .mount_with(&mut ctx, col, |_| {});
        let rc = RadioCard::new("ClickCard").mount_with(&mut ctx, col, move || {
            rcc.set(rcc.get() + 1);
        });

        let mut vl_m = VirtualListModel::uniform(20, px(24.0), px(80.0));
        let vl_h = VirtualList::default().mount(&mut ctx, col, None, None);
        vl_h.sync_rows(&mut ctx, &vl_m, |_, _, _| {});
        vl_m.scroll_by(0.0);

        let h_trig = Button::new("HcTrig").mount(&mut ctx, col);
        HoverCard::new()
            .width(px(160.0))
            .animate_enter(true)
            .attach(&mut ctx, h_trig.root(), move |c, panel| {
                hc_card_ref.set(Some(panel));
                Button::new("InsideHc").mount(c, panel);
            });
        let c_trig = Button::new("CtxTrig").mount(&mut ctx, col);
        ContextMenu::new(vec![MenuEntry::Item(MenuItem::new("x", "X"))]).attach(
            &mut ctx,
            c_trig.root(),
            |_| {},
        );
        let so = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .size(px(100.0), px(40.0))
                    .flex_shrink(0.0),
            )
            .mount(&mut ctx, col)
            .outer();

        (
            b_ico,
            b_dis,
            ib_t,
            seg,
            th,
            ff,
            ti,
            srch,
            sec,
            num,
            num_e,
            sel,
            combo,
            combo_d,
            cb,
            sw,
            rg,
            rc,
            h_trig.root(),
            c_trig.root(),
            so,
        )
    };
    app.step_window(win, 16.0).unwrap();

    let bdis_pt = center_of(&app, win, btn_dis.root());
    app.click(win, bdis_pt.x.0, bdis_pt.y.0);
    let seg_dis_node = app.window(win).unwrap().children(seg_h.root())[1];
    let seg_dis_pt = center_of(&app, win, seg_dis_node);
    app.click(win, seg_dis_pt.x.0, seg_dis_pt.y.0);
    let cb_dis_pt = center_of(&app, win, cb_h.root());
    app.click(win, cb_dis_pt.x.0, cb_dis_pt.y.0);
    let cd_pt = center_of(&app, win, combo_dis_h.root());
    app.click(win, cd_pt.x.0, cd_pt.y.0);
    let ctx_pt = center_of(&app, win, ctx_trig);
    app.click(win, ctx_pt.x.0, ctx_pt.y.0);
    let so_pt = center_of(&app, win, scroll_outer);
    app.click(win, so_pt.x.0, so_pt.y.0);
    let rc_item = app.window(win).unwrap().first_child(rc_h.root()).unwrap();
    let rc_pt = center_of(&app, win, rc_item);
    app.click(win, rc_pt.x.0, rc_pt.y.0);
    assert_eq!(rc_clicks.get(), 1);

    {
        let w = app.window_mut(win).unwrap();
        assert!(btn_ico.set_loading(w, false, &theme));
        assert!(btn_ico.set_loading(w, true, &theme));
        assert!(btn_ico.set_tone(w, ButtonTone::Primary, &theme));
        assert!(btn_ico.set_active(w, true, &theme));
        btn_ico.set_label(w, "NewLbl");
        assert!(ib_tint.set_loading(w, false, &theme));
        assert!(ib_tint.set_active(w, false, &theme));
        assert!(srch_h.set_loading(w, false, &theme));
    }
    app.step_window(win, 16.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        assert!(srch_h.focus(w));
    }
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some(SmolStr::new_static("x")),
        },
    );
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    assert!(!search_events.borrow().is_empty());

    {
        let w = app.window_mut(win).unwrap();
        let _ = w.set_editor_text_undoable(num_empty_h.text_node(), "", false);
        num_empty_h.focus(w);
    }
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    assert_eq!(
        num_empty_h.numeric_value(app.window(win).unwrap()),
        Some(6.0)
    );
    {
        let w = app.window_mut(win).unwrap();
        let _ = w.set_editor_text_undoable(num_empty_h.text_node(), "abc", false);
    }
    assert!(
        num_empty_h
            .numeric_value(app.window(win).unwrap())
            .is_none()
    );

    let ht_pt = center_of(&app, win, hc_trig);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: ht_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    if let Some(card_node) = hc_card.get() {
        let card_pt = center_of(&app, win, card_node);
        app.inject_input(
            win,
            InputKind::PointerMove {
                position: card_pt,
                modifiers: Modifiers::empty(),
            },
        );
        app.step_window(win, 16.0).unwrap();
        app.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(1.0), px(1.0)),
                modifiers: Modifiers::empty(),
            },
        );
        app.step_window(win, 160.0).unwrap();
    }

    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let p_left = Popover::new()
            .side(PopupSide::Left)
            .animate_enter(true)
            .open_anchored(&mut ctx, hc_trig, |_, _| {}, None);
        let p_right = Popover::new()
            .side(PopupSide::Right)
            .animate_enter(true)
            .open_anchored(&mut ctx, hc_trig, |_, _| {}, None);
        let p_bot = Popover::new()
            .side(PopupSide::Bottom)
            .animate_enter(true)
            .open_anchored(&mut ctx, hc_trig, |_, _| {}, None);
        p_left.dismiss(ctx.window);
        p_right.dismiss(ctx.window);
        p_bot.dismiss(ctx.window);
    }
    app.step_window(win, 160.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let mh = DropdownMenu::new(vec![
            MenuEntry::Item(MenuItem::new("c", "Chk").checked(false)),
            MenuEntry::Item(MenuItem::new("d", "Del").icon(IconName::Trash).danger(true)),
        ])
        .open(&mut ctx, hc_trig, |_| {});
        let _ = mh;
    }
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 160.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        assert!(sel_h.open(w, false));
    }
    app.step_window(win, 16.0).unwrap();
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        assert!(sel_h.set_disabled(w, true, &theme));
    }
    app.step_window(win, 160.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.open(w, false));
    }
    app.step_window(win, 16.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        combo_h.set_options(w, vec![SelectOption::new("x", "X")], Some(0), &theme);
        assert!(combo_h.open(w, false));
        assert!(combo_h.set_disabled(w, true, &theme));
    }
    app.step_window(win, 160.0).unwrap();

    let rg_items = app.window(win).unwrap().children(rg_h.root());
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(rg_items[0], true);
    }
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        assert!(rg_h.set_disabled(w, true, &theme));
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());

    {
        let w = app.window_mut(win).unwrap();
        let tid = toast_h.push(
            w,
            ToastItem::new(ToastTone::Info, "CustomId")
                .id(77)
                .duration_s(0.1),
            &theme,
        );
        assert_eq!(tid, 77);
        let tcard = *w.children(toast_h.root()).last().unwrap();
        w.remove_node(tcard);
        let now = w.clock_s();
        toast_h.tick(w, now, &theme);

        for n in [
            btn_ico.root(),
            ib_tint.root(),
            seg_h.root(),
            toast_h.root(),
            field_h.root(),
            ti_h.root(),
            srch_h.root(),
            sec_h.root(),
            num_h.root(),
            sel_h.root(),
            combo_h.root(),
            cb_h.root(),
            sw_h.root(),
            rg_h.root(),
        ] {
            w.remove_node(n);
        }

        assert!(!btn_ico.set_loading(w, true, &theme));
        assert!(!btn_ico.set_tone(w, ButtonTone::Default, &theme));
        assert!(!btn_ico.set_active(w, false, &theme));
        assert!(!btn_ico.set_disabled(w, true, &theme));
        btn_ico.set_label(w, "Dead");
        assert!(!ib_tint.set_loading(w, true, &theme));
        assert!(!ib_tint.set_tone(w, ButtonTone::Default, &theme));
        assert!(!ib_tint.set_active(w, false, &theme));
        assert!(!ib_tint.set_disabled(w, true, &theme));
        assert!(!seg_h.set_disabled(w, true, &theme));
        assert_eq!(
            toast_h.push(w, ToastItem::new(ToastTone::Info, "Dead"), &theme),
            0
        );
        field_h.set_helper(w, Some(SmolStr::new_static("Dead")), &theme);
        assert!(!ti_h.set_disabled(w, false, &theme));
        assert!(!ti_h.set_invalid(w, false, &theme));
        assert!(!ti_h.set_loading(w, false, &theme));
        assert!(!srch_h.set_disabled(w, false, &theme));
        assert!(!srch_h.set_invalid(w, false, &theme));
        assert!(!srch_h.set_loading(w, false, &theme));
        assert!(!sec_h.set_masked(w, false, &theme));
        assert!(!sec_h.set_disabled(w, false, &theme));
        assert!(!sec_h.set_invalid(w, false, &theme));
        assert!(!sec_h.set_loading(w, false, &theme));
        assert!(!num_h.set_disabled(w, false, &theme));
        assert!(!num_h.set_invalid(w, false, &theme));
        assert!(!num_h.set_loading(w, false, &theme));
        assert!(!sel_h.set_selected(w, None, &theme));
        sel_h.set_options(w, vec![], None, &theme);
        assert!(!sel_h.set_disabled(w, false, &theme));
        assert!(!sel_h.close(w));
        assert!(!combo_h.set_selected(w, None, &theme));
        combo_h.set_options(w, vec![], None, &theme);
        assert!(!combo_h.set_disabled(w, false, &theme));
        assert!(!combo_h.close(w));
        assert!(!cb_h.set_disabled(w, false, &theme));
        assert!(!sw_h.set_disabled(w, false, &theme));
        assert!(!rg_h.set_selected(w, None, &theme));
        assert!(!rg_h.set_disabled(w, false, &theme));
    }
}

#[test]
fn m3_controls_remaining_regions() {
    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "cov-controls-rem",
            LogicalSize::new(px(1200.0), px(900.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let btn_clicks = Rc::new(Cell::new(0usize));
    let seg_clicks = Rc::new(Cell::new(0usize));
    let tab_clicks = Rc::new(Cell::new(0usize));
    let menu_picks = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let sel_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let combo_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let ti_changes = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let srch_changes = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let num_changes = Rc::new(RefCell::new(Vec::<Option<f64>>::new()));
    let radio_picks = Rc::new(RefCell::new(Vec::<usize>::new()));

    let (
        btn_dis,
        mut btn_dead_lbl,
        mut ib_col,
        mut seg_tab,
        mut seg_cust,
        mut toast_h,
        scroll_root,
        scroll_vp,
        mut tab_h,
        mut ti_h,
        mut srch_h,
        mut sec_h,
        mut sec_dead,
        mut num_h,
        mut num_no_step,
        dd_anchor,
        ctx_target,
        hc_target,
        hc_no_anim,
        pop_anchor,
        mut sel_h,
        sel_single,
        mut combo_h,
        combo_empty,
        mut combo_single,
        mut cb_dis,
        mut rg_mix,
        _rg_all_dis,
        rg_all_dis_focus,
        mut rg_dead_items,
    ) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let _ = w.set_layout_style(
            root,
            LayoutStyle::default()
                .column()
                .size(px(1200.0), px(900.0))
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(4.0), px(4.0)),
        );
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let row1 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(6.0), px(4.0)),
            VisualStyle::default(),
        );
        let bc = Rc::clone(&btn_clicks);
        let b_dis = Button::new("DisBtn")
            .disabled(true)
            .mount_with(&mut ctx, row1, move || bc.set(bc.get() + 1));
        let b_dlbl = Button::new("DeadLbl").mount(&mut ctx, row1);
        let ib_c = IconButton::new(IconName::Settings, "Gear")
            .style(IconButtonStyle::TintOnly)
            .icon_color(Color::rgba8(200, 120, 40, 255))
            .mount(&mut ctx, row1);
        let s_tab = SegmentedControl::new(
            vec![
                SegmentedOption::new("1", "1"),
                SegmentedOption::new("2", "2"),
            ],
            0,
        )
        .tabular(true)
        .mount_with(&mut ctx, row1, |_| {});
        let sc = Rc::clone(&seg_clicks);
        let s_cust = SegmentedControl::new(
            vec![
                SegmentedOption::icon("l", IconName::Settings, "L"),
                SegmentedOption::icon("d", IconName::Activity, "D"),
            ],
            0,
        )
        .mount_custom_with(
            &mut ctx,
            row1,
            |c, p, _, _| {
                c.mount_box(
                    p,
                    LayoutStyle::default().size(px(8.0), px(8.0)),
                    VisualStyle::default(),
                )
            },
            move |_| sc.set(sc.get() + 1),
        )
        .0;

        let mut th = ToastHost::mount(&mut ctx);
        let _ = th.push(
            ctx.window,
            ToastItem::new(ToastTone::Success, "Long").duration_s(10.0),
            &theme,
        );

        let sa_r = ScrollArea::default()
            .axes(ScrollAxes::Both)
            .layout(LayoutStyle::default().size(px(140.0), px(80.0)))
            .mount(&mut ctx, row1);
        let (sroot, svp) = (sa_r.outer(), sa_r.viewport());
        ctx.mount_box(
            svp,
            LayoutStyle::default().size(px(300.0), px(200.0)),
            VisualStyle::default(),
        );

        let tc = Rc::clone(&tab_clicks);
        let th_tabs = TabBar::new(vec![TabItem::new("a", "A"), TabItem::new("b", "B")], 0)
            .mount_with(&mut ctx, row1, move |_| tc.set(tc.get() + 1));

        let row2 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(6.0), px(4.0)),
            VisualStyle::default(),
        );
        let tic = Rc::clone(&ti_changes);
        let tih = TextInput::new("a").mount_with(
            &mut ctx,
            row2,
            move |v| tic.borrow_mut().push(v),
            |_| {},
        );
        let src_c = Rc::clone(&srch_changes);
        let sh = SearchInput::new("q").mount_with(
            &mut ctx,
            row2,
            move |v| src_c.borrow_mut().push(v),
            |_| {},
        );
        let sech = SecretInput::new("pw").mount(&mut ctx, row2);
        let secd = SecretInput::new("pw2").mount(&mut ctx, row2);
        let nc = Rc::clone(&num_changes);
        let nh = NumberInput::new(10.0).min(0.0).max(50.0).mount_with(
            &mut ctx,
            row2,
            move |v| nc.borrow_mut().push(v),
            |_| {},
        );
        let nns = NumberInput::new(5.0)
            .show_stepper(false)
            .mount(&mut ctx, row2);

        let row3 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(6.0), px(4.0)),
            VisualStyle::default(),
        );
        let dda = Button::new("DDAnchor").mount(&mut ctx, row3).root();
        let ctxt = Button::new("Ctx").mount(&mut ctx, row3).root();
        let mp2 = Rc::clone(&menu_picks);
        ContextMenu::new(vec![MenuEntry::Item(MenuItem::new("c1", "CtxOne"))]).attach(
            &mut ctx,
            ctxt,
            move |id| mp2.borrow_mut().push(id),
        );
        let hct = Button::new("HC").mount(&mut ctx, row3).root();
        HoverCard::default().attach(&mut ctx, hct, |c, p| {
            c.mount_text(
                p,
                "HCBody",
                TextRole::Body,
                c.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });
        let hcna = Button::new("HCNA").mount(&mut ctx, row3).root();
        let pa = Button::new("PopA").mount(&mut ctx, row3).root();

        let row4 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(6.0), px(4.0)),
            VisualStyle::default(),
        );
        let sp = Rc::clone(&sel_picks);
        let sel = Select::new(
            vec![
                SelectOption::new("s0", "Zero"),
                SelectOption::new("s1", "One"),
            ],
            Some(0),
        )
        .mount_with(&mut ctx, row4, move |i| sp.borrow_mut().push(i));
        let sp2 = Rc::clone(&sel_picks);
        let sels = Select::new(vec![SelectOption::new("o0", "Only")], Some(0)).mount_with(
            &mut ctx,
            row4,
            move |i| sp2.borrow_mut().push(i),
        );
        let cp = Rc::clone(&combo_picks);
        let ch = Combobox::new(
            vec![
                SelectOption::new("c0", "Alpha"),
                SelectOption::new("c1", "Beta"),
            ],
            Some(0),
        )
        .tooltip("Combo Tip")
        .mount_with(&mut ctx, row4, move |i| cp.borrow_mut().push(i));
        let ce = Combobox::new(Vec::new(), None).mount(&mut ctx, row4);
        let cs = Combobox::new(vec![SelectOption::new("only", "Only")], None).mount(&mut ctx, row4);

        let row5 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(6.0), px(4.0)),
            VisualStyle::default(),
        );
        let cbd = Checkbox::new("DisCb", CheckState::Unchecked).mount_with(&mut ctx, row5, || {});
        let rpc = Rc::clone(&radio_picks);
        let rgm = RadioGroup::new(
            vec![
                RadioOption::new("r0", "Enabled"),
                RadioOption::new("r1", "DisOpt").disabled(true),
            ],
            None,
        )
        .mount_with(&mut ctx, row5, move |i| rpc.borrow_mut().push(i));
        let rgad = RadioGroup::new(
            vec![
                RadioOption::new("d1", "D1").disabled(true),
                RadioOption::new("d2", "D2").disabled(true),
            ],
            None,
        )
        .mount_with(&mut ctx, row5, |_| {});
        let rgadf = Button::new("InDis").mount(&mut ctx, rgad.root()).root();
        let rgdi = RadioGroup::new(vec![RadioOption::new("x", "X")], None).mount(&mut ctx, row5);

        ctx.window.mark_scene_dirty();
        (
            b_dis, b_dlbl, ib_c, s_tab, s_cust, th, sroot, svp, th_tabs, tih, sh, sech, secd, nh,
            nns, dda, ctxt, hct, hcna, pa, sel, sels, ch, ce, cs, cbd, rgm, rgad, rgadf, rgdi,
        )
    };
    app.step_window(win, 16.0).unwrap();

    let vbar_pos = {
        let w = app.window_mut(win).unwrap();
        let lbl = btn_dead_lbl.label_node();
        w.remove_node(lbl);
        assert!(btn_dead_lbl.set_disabled(w, true, &theme));
        assert!(ib_col.set_active(w, true, &theme));

        toast_h.tick(w, 1.0, &theme);

        let outer_rect = w.node_screen_rect(scroll_root);
        w.remove_node(scroll_vp);
        LogicalPoint::new(
            px(outer_rect.origin.x.0 + 4.0),
            px(outer_rect.origin.y.0 + 4.0),
        )
    };
    app.step_window(win, 16.0).unwrap();
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: vbar_pos,
            modifiers: Modifiers::empty(),
        },
    );

    {
        let w = app.window_mut(win).unwrap();
        let _ = w.focus_node(btn_dis.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(btn_clicks.get(), 0);

    {
        let w = app.window_mut(win).unwrap();
        let c0 = seg_cust.buttons()[0];
        assert!(w.focus_node(c0, true));
        assert!(seg_cust.set_disabled(w, true, &theme));
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        let t0 = seg_tab.buttons()[0];
        assert!(w.focus_node(t0, true));
        assert!(seg_tab.set_disabled(w, true, &theme));
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    assert_eq!(seg_clicks.get(), 0);

    {
        let w = app.window_mut(win).unwrap();
        let tab0 = w.children(tab_h.root())[0];
        assert!(w.focus_node(tab0, true));
        assert!(tab_h.set_disabled(w, true, &theme));
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    assert_eq!(tab_clicks.get(), 0);
    assert_eq!(tab_h.active(), 0);

    {
        let w = app.window_mut(win).unwrap();
        assert!(ti_h.set_loading(w, true, &theme));
        assert!(ti_h.set_disabled(w, true, &theme));
        assert!(ti_h.set_disabled(w, false, &theme));
        assert!(ti_h.set_value(w, "blocked_ti", true));
        assert!(srch_h.set_loading(w, true, &theme));
        assert!(srch_h.set_disabled(w, true, &theme));
        assert!(srch_h.set_disabled(w, false, &theme));
        assert!(srch_h.set_value(w, "blocked_srch", true));
        assert!(sec_h.set_loading(w, true, &theme));
        assert!(sec_h.set_disabled(w, true, &theme));
        assert!(sec_h.set_disabled(w, false, &theme));
        assert!(num_h.set_loading(w, true, &theme));
        assert!(num_h.set_disabled(w, true, &theme));
        assert!(num_h.set_disabled(w, false, &theme));
        assert!(num_h.set_value(w, "abc", true));
        assert!(num_h.numeric_value(w).is_none());
        let num_tn = num_no_step.text_node();
        w.remove_node(num_tn);
        assert!(num_no_step.numeric_value(w).is_none());
        assert!(num_no_step.set_disabled(w, true, &theme));
        assert!(num_no_step.set_loading(w, true, &theme));
        assert!(ti_changes.borrow().is_empty());
        assert!(srch_changes.borrow().is_empty());
        assert!(num_changes.borrow().is_empty());

        let sec_tn = sec_dead.text_node();
        w.remove_node(sec_tn);
        assert!(sec_dead.set_masked(w, false, &theme));
    }

    let sec_toggle_pt = center_of(&app, win, sec_h.toggle_button());
    app.click(win, sec_toggle_pt.x.0, sec_toggle_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    app.click(win, sec_toggle_pt.x.0, sec_toggle_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    assert!(sec_h.is_masked());
    let sec_dead_toggle = center_of(&app, win, sec_dead.toggle_button());
    app.click(win, sec_dead_toggle.x.0, sec_dead_toggle.y.0);
    app.step_window(win, 16.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let empty_menu =
            DropdownMenu::new(vec![MenuEntry::Divider]).open(&mut ctx, dd_anchor, |_| {});
        assert!(empty_menu.close(ctx.window));

        let mp = Rc::clone(&menu_picks);
        DropdownMenu::new(vec![
            MenuEntry::Item(MenuItem::new("m1", "First")),
            MenuEntry::Item(MenuItem::new("m2", "Second")),
        ])
        .open(&mut ctx, dd_anchor, move |id| mp.borrow_mut().push(id));
    }
    app.step_window(win, 16.0).unwrap();
    for key in [
        KeyCode::ArrowDown,
        KeyCode::ArrowUp,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Enter,
    ] {
        app.key_tap(win, key, Modifiers::empty());
    }
    assert_eq!(menu_picks.borrow().as_slice(), &["m2"]);

    let ctx_pt = center_of(&app, win, ctx_target);
    app.click(win, ctx_pt.x.0, ctx_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: ctx_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: ctx_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).unwrap();

    let hc_pt = center_of(&app, win, hc_target);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: hc_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    let card_node = {
        let w = app.window(win).unwrap();
        *w.children(w.portal_root()).last().unwrap()
    };
    let card_pt = center_of(&app, win, card_node);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: card_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    assert!(app.window(win).unwrap().is_alive(card_node));
    app.click(win, card_pt.x.0, card_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: hc_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    assert!(app.window(win).unwrap().is_alive(card_node));
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: card_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(1190.0), px(890.0)),
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..20 {
        app.step_window(win, 25.0).unwrap();
    }
    assert!(!app.window(win).unwrap().is_alive(card_node));

    app.inject_input(
        win,
        InputKind::PointerMove {
            position: hc_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    let card_node2 = {
        let w = app.window(win).unwrap();
        *w.children(w.portal_root()).last().unwrap()
    };
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(1190.0), px(890.0)),
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..20 {
        app.step_window(win, 25.0).unwrap();
    }
    assert!(!app.window(win).unwrap().is_alive(card_node2));

    {
        fn overlay_body(c: &mut UiContext<'_>, p: NodeId) {
            c.mount_text(
                p,
                "Body",
                TextRole::Meta,
                c.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        }
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let hch = HoverCard::default().animate_enter(false).open_anchored(
            &mut ctx,
            hc_no_anim,
            overlay_body,
        );
        let hch_root = hch.root();
        ctx.window.remove_node(hch_root);
        hch.dismiss(ctx.window, &theme);

        let hch2 = HoverCard::default()
            .width(px(180.0))
            .animate_enter(true)
            .open_anchored(&mut ctx, hc_no_anim, overlay_body);
        hch2.dismiss(ctx.window, &theme);

        for (idx, side) in [
            PopupSide::Bottom,
            PopupSide::Top,
            PopupSide::Left,
            PopupSide::Right,
        ]
        .into_iter()
        .enumerate()
        {
            let mut pop = Popover::default().side(side).animate_enter(idx % 2 == 0);
            if idx % 2 == 1 {
                pop = pop.width(px(180.0)).max_height(px(120.0));
            }
            let ph = pop.open_anchored(&mut ctx, pop_anchor, overlay_body, None);
            let _ = ctx.window.dismiss_overlay(ph.id());
        }
        assert_eq!(ModalPreset::SplitPicker.default_width(), px(840.0));
    }

    {
        let w = app.window_mut(win).unwrap();
        assert!(!sel_h.set_selected(w, Some(0), &theme));
        assert!(sel_h.set_selected(w, None, &theme));
        assert!(!sel_h.set_disabled(w, false, &theme));
        let _ = w.focus_node(sel_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(sel_h.is_open());
    {
        let w = app.window_mut(win).unwrap();
        sel_h.set_options(
            w,
            vec![
                SelectOption::new("n0", "NewZero"),
                SelectOption::new("n1", "NewOne"),
            ],
            Some(0),
            &theme,
        );
        assert!(!sel_h.is_open());
        assert!(sel_h.set_disabled(w, true, &theme));
        let _ = w.focus_node(sel_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!sel_h.is_open());
    {
        let w = app.window_mut(win).unwrap();
        assert!(sel_h.set_disabled(w, false, &theme));
        let _ = w.focus_node(sel_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(sel_h.is_open());
    {
        let w = app.window_mut(win).unwrap();
        let _ = w.focus_node(sel_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!sel_h.is_open());

    {
        let w = app.window_mut(win).unwrap();
        let _ = w.focus_node(sel_single.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    for key in [
        KeyCode::Home,
        KeyCode::ArrowDown,
        KeyCode::End,
        KeyCode::Enter,
    ] {
        app.key_tap(win, key, Modifiers::empty());
    }
    assert_eq!(sel_picks.borrow().as_slice(), &[0, 0]);

    {
        let w = app.window_mut(win).unwrap();
        assert!(!combo_h.set_selected(w, Some(0), &theme));
        assert!(combo_h.set_selected(w, None, &theme));
        assert!(!combo_h.set_disabled(w, false, &theme));
        let _ = w.focus_node(combo_empty.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!combo_empty.is_open());

    {
        let w = app.window_mut(win).unwrap();
        assert!(w.focus_node(combo_h.root(), true));
        assert!(combo_h.set_disabled(w, true, &theme));
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!combo_h.is_open());
    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.set_disabled(w, false, &theme));
        let _ = w.focus_node(combo_single.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(combo_single.is_open());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ShiftLeft, Modifiers::empty());
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyZ,
            state: KeyState::Down,
            repeat: false,
            text: Some(SmolStr::new_static("zzz")),
            modifiers: Modifiers::empty(),
        },
    );
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_single.close(w));
        let _ = w.focus_node(combo_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(combo_h.is_open());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!combo_h.is_open());
    {
        let w = app.window_mut(win).unwrap();
        let _ = w.focus_node(combo_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(combo_h.is_open());
    {
        let w = app.window_mut(win).unwrap();
        let _ = w.focus_node(combo_h.root(), true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(!combo_h.is_open());
    assert_eq!(combo_picks.borrow().as_slice(), &[0, 0]);

    {
        let w = app.window_mut(win).unwrap();
        assert!(w.focus_node(cb_dis.root(), true));
        assert!(cb_dis.set_disabled(w, true, &theme));
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());

    let dis_pt = {
        let w = app.window_mut(win).unwrap();
        assert!(!rg_mix.set_selected(w, None, &theme));
        assert!(rg_mix.set_selected(w, Some(0), &theme));
        assert!(rg_mix.set_selected(w, None, &theme));
        assert!(rg_mix.set_disabled(w, true, &theme));
        assert!(rg_mix.set_disabled(w, false, &theme));
        let dis_item = w.children(rg_mix.root())[1];
        center_of(&app, win, dis_item)
    };
    app.click(win, dis_pt.x.0, dis_pt.y.0);
    assert!(radio_picks.borrow().is_empty());

    {
        let w = app.window_mut(win).unwrap();
        assert!(w.focus_node(rg_all_dis_focus, true));
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());

    {
        let w = app.window_mut(win).unwrap();
        w.clear_children(rg_dead_items.root());
        assert!(rg_dead_items.set_disabled(w, true, &theme));
    }
}

#[test]
fn m2_headless_probes_and_retained_window_apis() {
    ui::headless::verify_core_math_color_theme();
    ui::headless::verify_reactive_tree_layout_scene();
    ui::headless::verify_text_resources_tooltip_kit();
    ui::headless::verify_window_interaction_headless();
    ui::headless::verify_platform_and_runtime();
    ui::headless::verify_render_backend();

    let mut ui_app = ui::app::App::new();
    assert_eq!(ui_app.resources().used_bytes(), 0);
    assert_eq!(ui_app.resources_mut().eviction_count(), 0);

    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "retained-window-apis",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (vp, ed_node, pop_id) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let _ = w.set_layout_style(
            root,
            LayoutStyle::default().column().size(px(640.0), px(480.0)),
        );
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let vp = ScrollArea::default()
            .axes(ScrollAxes::Vertical)
            .layout(LayoutStyle::default().size(px(200.0), px(100.0)))
            .mount(&mut ctx, root)
            .viewport();
        ctx.mount_box(
            vp,
            LayoutStyle::default().size(px(200.0), px(400.0)),
            VisualStyle::default(),
        );
        let ed = TextInput::new("init").mount(&mut ctx, root);
        let anchor = Button::new("Pop").mount(&mut ctx, root).root();
        let pop = Popover::default().open_anchored(
            &mut ctx,
            anchor,
            |c, p| {
                c.mount_text(
                    p,
                    "Body",
                    TextRole::Meta,
                    c.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
            },
            None,
        );
        (vp, ed.text_node(), pop.id())
    };
    app.step_window(win, 16.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        w.restore_scroll_offset(vp, LogicalPoint::new(px(0.0), px(40.0)));
        assert_eq!(w.scroll_offset(vp).y, px(40.0));
        w.set_editor_text(ed_node, "updated");
        assert_eq!(w.editor_text(ed_node).as_deref(), Some("updated"));
        w.set_overlay_placement(
            pop_id,
            None,
            Some(PopupPlacement {
                anchor: LogicalRect::new(px(10.0), px(20.0), px(40.0), px(24.0)),
                side: PopupSide::Bottom,
                align: PopupAlign::Start,
                offset: 4.0,
                margin: 8.0,
            }),
        );
        w.dismiss_overlay(pop_id);
    }
}
