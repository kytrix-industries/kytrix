use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;
use ui::{
    animation::{Easing, GpuMotionSlot, NodeMotionSnapshot, PropertyKind},
    color::Color,
    controls::{
        button::{
            Button, ButtonTone, IconButton, IconButtonStyle, IconTintColors, SegmentedControl,
            SegmentedOption,
        },
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader, ProgressBar, RatioBar, Spinner,
        },
        markdown::MarkdownView,
        navigation::ScrollArea,
        overlay::{ConfirmDialog, HoverCard, Popover},
        select::{Combobox, Select, SelectOption, SelectTone},
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, Switch},
        virtual_list::{VirtualList, VirtualListModel},
    },
    error::NodeError,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};

fn center_of(app: &HeadlessApp, win: ui::tree::WindowId, node: NodeId) -> LogicalPoint {
    let g = app.window(win).unwrap().node_rect(node).unwrap();
    LogicalPoint::new(
        px(g.origin.x.value() + g.size.width.value() * 0.5),
        px(g.origin.y.value() + g.size.height.value() * 0.5),
    )
}

#[test]
fn buttons_icon_buttons_segmented_and_feedback_full_coverage() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "btn-feedback-cov",
            LogicalSize::new(px(720.0), px(1280.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let seg_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let sp = Rc::clone(&seg_picks);

    let (plain_btn, seg_nodes, seg_mount_nodes) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(6.0)),
        );

        let b_plain = Button::new("Plain")
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Search)
            .trailing_icon(IconName::ChevronDown)
            .full_width(true)
            .tabular(true)
            .mount(&mut ctx, root)
            .root();
        for tone in [
            ButtonTone::Primary,
            ButtonTone::Default,
            ButtonTone::Secondary,
            ButtonTone::Ghost,
            ButtonTone::Buy,
            ButtonTone::Sell,
            ButtonTone::Danger,
        ] {
            Button::new("Tone")
                .tone(tone)
                .active(true)
                .mount(&mut ctx, root);
        }
        Button::new("Dis").disabled(true).mount(&mut ctx, root);

        IconButton::new(IconName::Settings, "Settings")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .active(true)
            .mount_with(&mut ctx, root, || {});
        IconButton::new(IconName::Bell, "Bell")
            .tone(ButtonTone::Secondary)
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, || {});
        IconButton::new(IconName::Lock, "Lock")
            .tone(ButtonTone::Ghost)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});
        IconButton::new(IconName::Close, "TintClose")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip("TintClose")
            .mount_with(&mut ctx, root, || {});
        IconButton::new(IconName::Bell, "TintAccent")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tint_colors(IconTintColors::accent(&ctx.theme))
            .disabled(true)
            .mount_with(&mut ctx, root, || {});

        SegmentedControl::new(vec![SegmentedOption::new("only", "Only")], 0)
            .size(ControlSize::Sm)
            .mount(&mut ctx, root);
        let sm_nodes = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, root)
        .buttons()
        .to_vec();
        let s_nodes = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
                SegmentedOption::new("c", "C"),
            ],
            1,
        )
        .mount_with(&mut ctx, root, move |i| sp.borrow_mut().push(i))
        .buttons()
        .to_vec();

        for tone in [
            BadgeTone::Neutral,
            BadgeTone::Accent,
            BadgeTone::Up,
            BadgeTone::Down,
            BadgeTone::Warning,
            BadgeTone::Danger,
            BadgeTone::Info,
        ] {
            let mut b = Badge::new("B").tone(tone).live_dot(true);
            b.tabular = tone == BadgeTone::Neutral;
            b.mount(&mut ctx, root);
            ProgressBar::new(0.5)
                .tone(tone)
                .height(px(6.0))
                .mount(&mut ctx, root);
        }
        ProgressBar::new(0.0).mount(&mut ctx, root);

        RatioBar::new(0.0).height(px(6.0)).mount(&mut ctx, root);
        RatioBar::new(0.5).mount(&mut ctx, root);
        RatioBar::new(1.0).mount(&mut ctx, root);

        Spinner::new(px(14.0)).mount(&mut ctx, root);
        Spinner::new(px(14.0))
            .color(Color::WHITE)
            .mount(&mut ctx, root);
        BrandLoader::new(px(24.0)).mount(&mut ctx, root);
        BrandLoader::new(px(36.0)).mount(&mut ctx, root);

        AlertBanner::new("Plain", AlertTone::Info).mount(&mut ctx, root);
        for tone in [
            AlertTone::Info,
            AlertTone::Success,
            AlertTone::Warning,
            AlertTone::Danger,
        ] {
            AlertBanner::new("Alert", tone)
                .detail("Detail")
                .mount(&mut ctx, root);
        }
        (b_plain, s_nodes, sm_nodes)
    };

    app.step_window(win, 16.0).expect("step");
    let bp = center_of(&app, win, plain_btn);
    app.click(win, bp.x.value(), bp.y.value());

    let smp = center_of(&app, win, seg_mount_nodes[1]);
    app.click(win, smp.x.value(), smp.y.value());

    let sp0 = center_of(&app, win, seg_nodes[0]);
    app.click(win, sp0.x.value(), sp0.y.value());
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyX, Modifiers::empty());
    assert_eq!(seg_picks.borrow().as_slice(), &[0, 2, 0, 0, 2]);
}

#[test]
fn menu_tabs_select_and_virtual_list_full_coverage() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "menu-select-tabs-cov",
            LogicalSize::new(px(760.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let tab_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let sel_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let vl_scrolls = Rc::new(RefCell::new(Vec::<f32>::new()));

    let tp = Rc::clone(&tab_picks);
    let sp = Rc::clone(&sel_picks);
    let vs = Rc::clone(&vl_scrolls);

    let (
        tab_nodes,
        sel_empty_trigger,
        sel_mount_trigger,
        sel_trigger,
        sel_custom_a11y_trigger,
        vl_root,
    ) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(6.0)),
        );

        TabBar::new(vec![TabItem::new("one", "One")], 0)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, |_| {});
        TabBar::new(vec![TabItem::new("a", "A"), TabItem::new("b", "B")], 0)
            .flush_bottom(true)
            .mount(&mut ctx, root);
        TabBar::new(vec![TabItem::new("a", "A"), TabItem::new("b", "B")], 1)
            .disabled(true)
            .mount(&mut ctx, root);
        let t_nodes = TabBar::new(
            vec![
                TabItem::new("a", "A"),
                TabItem::new("b", "B"),
                TabItem::new("c", "C"),
            ],
            1,
        )
        .mount_with(&mut ctx, root, move |i| tp.borrow_mut().push(i))
        .tabs()
        .to_vec();

        let s_empty_trig = Select::new(vec![], None)
            .placeholder("None")
            .size(ControlSize::Xs)
            .width(px(120.0))
            .popup_min_width(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, root)
            .root();
        Select::new(vec![SelectOption::new("x", "X")], None)
            .disabled(true)
            .mount(&mut ctx, root);
        let sm_trig = Select::new(
            vec![
                SelectOption::new("m1", "MountOne"),
                SelectOption::new("m2", "MountTwo"),
            ],
            Some(0),
        )
        .animate_enter(false)
        .mount(&mut ctx, root)
        .root();
        let s_trig = Select::new(
            vec![
                SelectOption::new("a", "Alpha").meta("m1"),
                SelectOption::new("b", "Beta"),
            ],
            None,
        )
        .mount_with(&mut ctx, root, move |i| sp.borrow_mut().push(i))
        .root();
        let s_custom_trig = Select::new(
            vec![
                SelectOption::new("c1", "One"),
                SelectOption::new("c2", "Two"),
            ],
            Some(0),
        )
        .mount(&mut ctx, root)
        .root();
        ctx.set_a11y(
            s_custom_trig,
            accesskit::Role::ComboBox,
            SmolStr::new_static("Custom Label"),
            Some(SmolStr::new_static("One")),
        );

        let mut vl_empty = VirtualListModel::uniform(0, px(24.0), px(100.0));
        vl_empty.keep_on_newest = true;
        let vl_e1 = VirtualList::default().mount(&mut ctx, root, None, None);
        vl_e1.sync_rows(&mut ctx, &vl_empty, |_, _, _| {});
        let vl_e2 = VirtualList::new("empty-named")
            .empty_title("Nothing here")
            .mount(&mut ctx, root, None, None);
        vl_e2.sync_rows(&mut ctx, &vl_empty, |_, _, _| {});

        let mut vl_model = VirtualListModel::uniform(20, px(24.0), px(72.0));
        assert!(!vl_model.scroll_by(f32::NAN));
        assert!(vl_model.scroll_by(40.0));
        let vl_rows = VirtualList::new("rows").separators(true).mount(
            &mut ctx,
            root,
            Some(Rc::new(RefCell::new(move |dy| vs.borrow_mut().push(dy)))),
            None,
        );
        vl_rows.sync_rows(&mut ctx, &vl_model, |ctx, slot, r| {
            ctx.mount_text(
                slot,
                SmolStr::new(format!("r{r}")),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });
        let vl_r = vl_rows.root();
        let vl_no_sep = VirtualList::new("no-sep")
            .separators(false)
            .mount(&mut ctx, root, None, None);
        vl_no_sep.sync_rows(&mut ctx, &vl_model, |_, _, _| {});

        (t_nodes, s_empty_trig, sm_trig, s_trig, s_custom_trig, vl_r)
    };

    app.step_window(win, 16.0).expect("step");

    let t0 = center_of(&app, win, tab_nodes[0]);
    app.click(win, t0.x.value(), t0.y.value());
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyA, Modifiers::empty());
    assert_eq!(tab_picks.borrow().as_slice(), &[0, 2, 0, 0, 2]);

    let sep = center_of(&app, win, sel_empty_trigger);
    app.click(win, sep.x.value(), sep.y.value());
    assert!(!app.window(win).unwrap().has_open_popups());

    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(sel_mount_trigger, true);
    }
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 16.0).expect("mount select open");
    assert!(app.window(win).unwrap().has_open_popups());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 160.0).expect("mount select exit");
    assert!(!app.window(win).unwrap().has_open_popups());

    let stp = center_of(&app, win, sel_trigger);
    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel open");
    assert!(app.window(win).unwrap().has_open_popups());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 160.0).expect("sel enter commit");
    assert!(!app.window(win).unwrap().has_open_popups());

    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel reopen");
    assert!(app.window(win).unwrap().has_open_popups());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(sel_trigger, true);
    }
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 160.0)
        .expect("sel keyboard toggle close");
    assert!(!app.window(win).unwrap().has_open_popups());

    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel reopen 2");
    assert!(app.window(win).unwrap().has_open_popups());
    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 160.0)
        .expect("sel owner click dismiss");
    assert!(!app.window(win).unwrap().has_open_popups());

    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel reopen pick");
    let open_list = app.window(win).unwrap().top_popup_root().unwrap();
    let first_opt = {
        let w = app.window(win).unwrap();
        let outer = w.first_child(open_list).unwrap();
        let vp = w.first_child(outer).unwrap();
        let items_col = w.first_child(vp).unwrap();
        w.first_child(items_col).unwrap()
    };
    let fop = center_of(&app, win, first_opt);
    app.click(win, fop.x.value(), fop.y.value());
    app.step_window(win, 160.0).expect("sel pick exit");
    assert_eq!(sel_picks.borrow().as_slice(), &[0, 0, 0]);

    let sc_pt = center_of(&app, win, sel_custom_a11y_trigger);
    app.click(win, sc_pt.x.value(), sc_pt.y.value());
    app.step_window(win, 16.0).expect("custom select open");
    let custom_list = app.window(win).unwrap().top_popup_root().unwrap();
    let second_opt = {
        let w = app.window(win).unwrap();
        let outer = w.first_child(custom_list).unwrap();
        let vp = w.first_child(outer).unwrap();
        let items_col = w.first_child(vp).unwrap();
        w.children(items_col).last().copied().unwrap()
    };
    let sop = center_of(&app, win, second_opt);
    app.click(win, sop.x.value(), sop.y.value());
    app.step_window(win, 160.0).expect("custom select exit");
    {
        let w = app.window(win).unwrap();
        assert_eq!(w.a11y_label(sel_custom_a11y_trigger), Some("Two"));
        assert_eq!(w.a11y_value(sel_custom_a11y_trigger), Some("Two"));
    }

    let vlp = center_of(&app, win, vl_root);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: vlp,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(30.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: vlp,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!vl_scrolls.borrow().is_empty());
}

#[test]
fn navigation_overlays_toggles_and_markdown_full_coverage() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "nav-ov-tog-md",
            LogicalSize::new(px(900.0), px(1800.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let dialog_events = Rc::new(RefCell::new(Vec::<&'static str>::new()));

    let de1 = Rc::clone(&dialog_events);
    let de2 = Rc::clone(&dialog_events);

    {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(6.0)))
                .gap(px(0.0), px(4.0)),
        );

        let _ = ScrollArea::default()
            .axes(ScrollAxes::Horizontal)
            .mount(&mut ctx, root);
        let _ = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(120.0), px(30.0)))
            .mount(&mut ctx, root);

        Checkbox::new("Bounce", CheckState::Checked).mount_with(&mut ctx, root, || {});
        Checkbox::new("DisChk", CheckState::Indeterminate)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});
        Switch::new(false)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});
        Switch::new(true).mount_with(&mut ctx, root, || {});
        Switch::new(false).mount_with(&mut ctx, root, || {});

        MarkdownView::new(
            "# H1\n## H2\n### H3\n\n> Quoted *italic* ~~strike~~ `code` line1\nline2  \nline3\n\n1. First\n2. Second\n\n- Bullet\n\n```rust\nlet x = 1;\n```\n\n---\n\n[Link1](https://a.test) and [Link2](https://b.test)\n\n<!-- html -->\n\n| A | B |\n|---|---|\n| 1 | 2 |\n",
        )
        .compact(false)
        .mount(&mut ctx, root);
    }

    app.step_window(win, 16.0).expect("step");

    let dlg_handle = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));

        let nd_handle = ConfirmDialog::new("NonDismiss")
            .dismissible(false)
            .show_confirm(false)
            .animate_enter(false)
            .cancel_label("Close")
            .mount_with(&mut ctx, || {}, || {}, None);
        ctx.window.close_overlay_immediately(nd_handle.id());
        ConfirmDialog::new("FullDlg")
            .description("Desc")
            .confirm_label("Yes", ButtonTone::Primary)
            .cancel_label("No")
            .dismissible(true)
            .mount_with(
                &mut ctx,
                move || de1.borrow_mut().push("confirm"),
                move || de2.borrow_mut().push("cancel"),
                None,
            )
    };
    let dlg_modal = dlg_handle.panel();
    app.step_window(win, 200.0).expect("overlays mounted");

    let confirm_btn = {
        let w = app.window(win).unwrap();
        let footer = w.children(dlg_modal).last().copied().unwrap();
        let c_btn = w.first_child(footer).unwrap();
        w.next_sibling(c_btn).unwrap()
    };
    let p_confirm = center_of(&app, win, confirm_btn);
    app.click(win, p_confirm.x.value(), p_confirm.y.value());
    app.step_window(win, 200.0).expect("confirm close");

    let de3 = Rc::clone(&dialog_events);
    let dlg_cancel = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("CancelDlg")
            .cancel_label("No")
            .animate_enter(false)
            .mount_with(
                &mut ctx,
                || {},
                move || de3.borrow_mut().push("cancel"),
                None,
            )
    };
    app.step_window(win, 16.0).expect("cancel dlg mounted");
    let cancel_btn = {
        let w = app.window(win).unwrap();
        let footer = w.children(dlg_cancel.panel()).last().copied().unwrap();
        w.first_child(footer).unwrap()
    };
    let p_cancel = center_of(&app, win, cancel_btn);
    app.click(win, p_cancel.x.value(), p_cancel.y.value());
    app.step_window(win, 200.0).expect("cancel close");

    let dlg_hdr = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("HdrDlg")
            .dismissible(true)
            .animate_enter(false)
            .mount_with(&mut ctx, || {}, || {}, None)
    };
    app.step_window(win, 16.0).expect("hdr dlg mounted");
    let hdr_close = {
        let w = app.window(win).unwrap();
        let hdr = w.first_child(dlg_hdr.panel()).unwrap();
        w.children(hdr).last().copied().unwrap()
    };
    let p_hdr = center_of(&app, win, hdr_close);
    app.click(win, p_hdr.x.value(), p_hdr.y.value());
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(dialog_events.borrow().contains(&"confirm"));
    assert!(dialog_events.borrow().contains(&"cancel"));

    {
        let w = app.window_mut(win).unwrap();
        dlg_hdr.dismiss(w);
        dlg_hdr.dismiss(w);
        dlg_cancel.dismiss(w);
        dlg_handle.dismiss(w);
    }
    app.step_window(win, 200.0).expect("dismissed");

    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();

        let mut empty_seg = SegmentedControl::new(vec![], 0).mount(&mut ctx, root);
        assert_eq!(empty_seg.selected(), 0);
        assert!(!empty_seg.set_selected(ctx.window, 0, &theme));
        let seg_root = empty_seg.root();
        ctx.remove_node(seg_root);

        let mut seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
                SegmentedOption::new("c", "C"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        assert_eq!(seg.selected(), 0);
        let b0 = seg.buttons()[0];
        let b1 = seg.buttons()[1];
        let b1_label = ctx.window.first_child(b1).unwrap();
        ctx.window.remove_node(b0);
        ctx.window.remove_node(b1_label);
        assert!(seg.set_selected(ctx.window, 1, &theme));
        assert!(seg.set_selected(ctx.window, 2, &theme));
        assert_eq!(seg.selected(), 2);
        let seg_r = seg.root();
        ctx.window.remove_node(seg_r);
        assert!(!seg.set_selected(ctx.window, 0, &theme));

        let mut empty_tabs = TabBar::new(vec![], 0).mount(&mut ctx, root);
        assert_eq!(empty_tabs.active(), 0);
        assert!(!empty_tabs.set_active(ctx.window, 0, &theme));
        let et_root = empty_tabs.root();
        ctx.window.remove_node(et_root);

        let mut seg_tabs = TabBar::new(vec![TabItem::new("x", "X"), TabItem::new("y", "Y")], 0)
            .flush_bottom(true)
            .mount(&mut ctx, root);
        assert!(seg_tabs.set_active(ctx.window, 1, &theme));
        assert_eq!(seg_tabs.active(), 1);
        let t0 = seg_tabs.tabs()[0];
        let t1 = seg_tabs.tabs()[1];
        let t1_label = ctx.window.first_child(t1).unwrap();
        ctx.window
            .set_text_content(t1_label, ui::text::shaper::TextContent::plain("Y"));
        assert!(seg_tabs.set_active(ctx.window, 0, &theme));
        ctx.window.remove_node(t0);
        ctx.window.remove_node(t1_label);
        assert!(seg_tabs.set_active(ctx.window, 1, &theme));
        let st_root = seg_tabs.root();
        ctx.window.remove_node(st_root);
        assert!(!seg_tabs.set_active(ctx.window, 0, &theme));

        let mut badge_no_dot = Badge::new("NO_DOT")
            .tone(BadgeTone::Neutral)
            .live_dot(false)
            .mount(&mut ctx, root);
        badge_no_dot.set_content(ctx.window, "CHANGED", BadgeTone::Danger, &theme);
        let bnd_root = badge_no_dot.root();
        ctx.window.remove_node(bnd_root);
        badge_no_dot.set_content(ctx.window, "DEAD", BadgeTone::Up, &theme);

        let mut banner = AlertBanner::new("Warn", AlertTone::Warning)
            .detail("Some detail")
            .mount(&mut ctx, root);
        banner.set_content(ctx.window, AlertTone::Danger, "Err", None, &theme);
        let bn_root = banner.root();
        ctx.window.remove_node(bn_root);
        banner.set_content(ctx.window, AlertTone::Info, "Dead", None, &theme);

        let mut prog = ProgressBar::new(0.5).mount(&mut ctx, root);
        assert!((prog.value() - 0.5).abs() < 1e-4);
        assert!(prog.set_value(ctx.window, 0.0));
        assert_eq!(prog.value(), 0.0);

        let mut ratio = RatioBar::new(0.5).mount(&mut ctx, root);
        let _ = ratio.root();
        assert!(ratio.set_ratio(ctx.window, 0.0));
        assert!(ratio.set_ratio(ctx.window, 1.0));

        let mut dis_cb = Checkbox::new("DisMut", CheckState::Checked)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});
        assert_eq!(dis_cb.state(), CheckState::Checked);
        assert!(dis_cb.set_state(ctx.window, CheckState::Unchecked, &theme));
        assert!(dis_cb.set_state(ctx.window, CheckState::Indeterminate, &theme));
        assert_eq!(dis_cb.state(), CheckState::Indeterminate);

        let mut dis_sw = Switch::new(true)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});
        assert!(dis_sw.checked());
        assert!(dis_sw.set_checked(ctx.window, false, &theme));
        assert!(!dis_sw.checked());
        assert!(dis_sw.set_checked(ctx.window, true, &theme));
    }
}

#[test]
fn select_ghost_top_scrollable_and_hidpi_popup_no_drift() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "select-hidpi-no-drift",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::new(1.5),
        )
        .expect("window");

    let theme = Theme::dark();
    let picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let p_top = Rc::clone(&picks);
    let p_bot = Rc::clone(&picks);

    let (top_select, bottom_select, ticker_label) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .fill()
                .justify_between()
                .padding(LogicalEdges::all(px(12.0))),
        );
        let top_bar = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        let opts: Vec<SelectOption> = (0..16)
            .map(|i| {
                SelectOption::new(format!("tf-{i}"), format!("Interval {i}"))
                    .trigger_label(format!("{i}m"))
            })
            .collect();
        let top_s = Select::new(opts.clone(), Some(0))
            .size(ControlSize::Xs)
            .tone(SelectTone::Default)
            .fit_content(true)
            .popup_min_width(px(120.0))
            .max_popup_height(px(140.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::Start)
            .animate_enter(false)
            .mount_with(&mut ctx, top_bar, move |i| p_top.borrow_mut().push(i))
            .root();

        let ticker = ctx.mount_text(
            root,
            "100.00",
            TextRole::Numeric,
            theme.palette.text_primary,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(400.0), px(120.0))
                .width(px(80.0)),
        );

        let bot_bar = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end()
                .align_center(),
            VisualStyle::default(),
        );
        let bot_s = Select::new(opts, Some(1))
            .size(ControlSize::Xs)
            .tone(SelectTone::Ghost)
            .fit_content(true)
            .leading_icon(IconName::Globe)
            .popup_min_width(px(150.0))
            .max_popup_height(px(140.0))
            .popup_side(PopupSide::Top)
            .popup_align(PopupAlign::End)
            .animate_enter(false)
            .mount_with(&mut ctx, bot_bar, move |i| p_bot.borrow_mut().push(i))
            .root();

        (top_s, bot_s, ticker)
    };

    app.step_window(win, 16.0).expect("init");

    for (label, trig) in [("bottom", top_select), ("top", bottom_select)] {
        let pt = center_of(&app, win, trig);
        app.click(win, pt.x.value(), pt.y.value());
        app.step_window(win, 16.0).expect("open");

        let popup = app
            .window(win)
            .unwrap()
            .top_popup_root()
            .expect("popup open");
        let (vp, first_row) = {
            let w = app.window(win).unwrap();
            let outer = w.first_child(popup).unwrap();
            let vp = w.first_child(outer).unwrap();
            let items_col = w.first_child(vp).unwrap();
            (vp, w.first_child(items_col).unwrap())
        };
        let initial_popup_y = app
            .window(win)
            .unwrap()
            .node_rect(popup)
            .unwrap()
            .origin
            .y
            .0;
        let initial_row_y = app
            .window(win)
            .unwrap()
            .node_rect(first_row)
            .unwrap()
            .origin
            .y
            .0;

        for tick in 0..8 {
            {
                let w = app.window_mut(win).unwrap();
                w.set_text(ticker_label, format!("{:.2}", 100.0 + tick as f32 * 0.25));
            }
            app.step_window(win, 16.0).expect("tick");
            let cur_popup_y = app
                .window(win)
                .unwrap()
                .node_rect(popup)
                .unwrap()
                .origin
                .y
                .0;
            let cur_row_y = app
                .window(win)
                .unwrap()
                .node_rect(first_row)
                .unwrap()
                .origin
                .y
                .0;
            assert!(
                (cur_popup_y - initial_popup_y).abs() < 1.0
                    && (cur_row_y - initial_row_y).abs() < 1.0,
                "{label} popup drifted at tick {tick}: popup {initial_popup_y}->{cur_popup_y}, row {initial_row_y}->{cur_row_y}"
            );
        }

        let max_scroll_y = app.window(win).unwrap().scroll_max_offset(vp).y.value();
        assert!(
            max_scroll_y > 20.0,
            "{label} long select menu should be vertically scrollable, got max_scroll_y={max_scroll_y}"
        );

        app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
        app.key_tap(win, KeyCode::Enter, Modifiers::empty());
        app.step_window(win, 16.0).expect("arrow down enter");
        assert!(!app.window(win).unwrap().has_open_popups());
    }

    assert!(!picks.borrow().is_empty());
}

#[test]
fn virtual_list_scroll_target_area_and_horizontal_passthrough() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "vl-scroll-target-passthrough",
            LogicalSize::new(px(300.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let theme = Theme::dark();
    let seen_dy = Rc::new(RefCell::new(Vec::<f32>::new()));
    let (h_vp, vl_root) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let h_vp = ScrollArea::new()
            .axes(ScrollAxes::Horizontal)
            .layout(
                LayoutStyle::default()
                    .row()
                    .size(px(300.0), px(300.0))
                    .overflow_hidden(),
            )
            .mount(&mut ctx, root)
            .viewport();
        let wide_inner = ctx.mount_box(
            h_vp,
            LayoutStyle::default()
                .column()
                .size(px(700.0), px(300.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let model = VirtualListModel::uniform(2, px(24.0), px(300.0));
        let rec = Rc::clone(&seen_dy);
        let vl_h = VirtualList::new("short list").mount(
            &mut ctx,
            wide_inner,
            Some(Rc::new(RefCell::new(move |dy| rec.borrow_mut().push(dy)))),
            None,
        );
        vl_h.sync_rows(&mut ctx, &model, |ctx, slot, idx| {
            ctx.mount_box(
                slot,
                LayoutStyle::default()
                    .size(px(700.0), px(24.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let _ = idx;
        });
        let vl_root = vl_h.root();
        (h_vp, vl_root)
    };
    app.step_window(win, 16.0).expect("layout");

    let vl_rect = app
        .window(win)
        .unwrap()
        .node_rect(vl_root)
        .expect("vl rect");
    let empty_pos = LogicalPoint::new(
        px(vl_rect.origin.x.0 + 40.0),
        px(vl_rect.origin.y.0 + 200.0),
    );
    let target_scroll = app.inject_input(
        win,
        InputKind::Scroll {
            position: empty_pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(45.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(target_scroll.handled);
    assert_eq!(seen_dy.borrow().as_slice(), &[45.0]);

    seen_dy.borrow_mut().clear();
    let shift_horiz = app.inject_input(
        win,
        InputKind::Scroll {
            position: empty_pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    assert!(shift_horiz.scroll_changed);
    assert!(seen_dy.borrow().is_empty());
    assert!((app.window(win).unwrap().scroll_offset(h_vp).x.0 - 80.0).abs() < 0.5);
}

fn count_window_nodes(w: &ui::app::Window) -> usize {
    let mut stack = vec![w.root()];
    let mut total = 0usize;
    while let Some(node) = stack.pop() {
        total += 1;
        stack.extend(w.children(node));
    }
    total
}

#[test]
fn segmented_control_icon_and_custom_segments_zero_layout_and_a11y() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "seg-ext",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();
    let icon_events = Rc::new(RefCell::new(Vec::<usize>::new()));
    let custom_events = Rc::new(RefCell::new(Vec::<usize>::new()));

    let (mut icon_seg, mut custom_seg, custom_bars, readonly_custom) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );

        let ie = Rc::clone(&icon_events);
        let icon_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon("grid", IconName::Grid, "Grid view").tooltip("Grid tip"),
                SegmentedOption::icon("layers", IconName::Layers, "Layers view")
                    .tooltip("Layers tip"),
                SegmentedOption::icon("flame", IconName::Flame, "Flame view").tooltip("Flame tip"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .a11y_label("View switcher")
        .mount_with(&mut ctx, col, move |idx| ie.borrow_mut().push(idx));

        let ce = Rc::clone(&custom_events);
        let (custom_seg, custom_bars) = SegmentedControl::new(
            vec![
                SegmentedOption::new("m0", "Mode 0").tooltip("Tip 0"),
                SegmentedOption::new("m1", "Mode 1").tooltip("Tip 1"),
                SegmentedOption::new("m2", "Mode 2").tooltip("Tip 2"),
            ],
            1,
        )
        .size(ControlSize::Sm)
        .a11y_label("Custom modes")
        .mount_custom_with(
            &mut ctx,
            col,
            |ctx, btn, _idx, active| {
                let bar = ctx.mount_box(
                    btn,
                    LayoutStyle::default().size(px(10.0), px(4.0)),
                    VisualStyle::default().with_background(if active {
                        ctx.theme.palette.market_up
                    } else {
                        ctx.theme.palette.text_dim
                    }),
                );
                ctx.window.set_pointer_transparent(bar, true);
                bar
            },
            move |idx| ce.borrow_mut().push(idx),
        );

        let (readonly_custom, _) = SegmentedControl::new(
            vec![SegmentedOption::new("r0", "Readonly 0")],
            0,
        )
        .mount_custom(&mut ctx, col, |ctx, btn, _, _| {
            ctx.mount_box(
                btn,
                LayoutStyle::default().size(px(8.0), px(8.0)),
                VisualStyle::default(),
            )
        });

        (icon_seg, custom_seg, custom_bars, readonly_custom)
    };

    app.step_window(win, 16.0).expect("initial layout");
    let baseline_nodes = count_window_nodes(app.window(win).unwrap());

    {
        let w = app.window(win).unwrap();
        assert_eq!(
            w.a11y_role(icon_seg.root()),
            Some(accesskit::Role::RadioGroup)
        );
        assert_eq!(w.a11y_label(icon_seg.root()), Some("View switcher"));
        assert_eq!(
            w.a11y_role(custom_seg.root()),
            Some(accesskit::Role::RadioGroup)
        );
        assert_eq!(w.a11y_label(custom_seg.root()), Some("Custom modes"));
        assert_eq!(readonly_custom.selected(), 0);

        let dim_xs = ControlSize::Xs.height().0;
        let dim_sm = ControlSize::Sm.height().0;
        let inner_xs = dim_xs - theme.spacing.xxs.0 * 2.0;
        let inner_sm = dim_sm - theme.spacing.xxs.0 * 2.0;
        assert!((w.node_screen_rect(icon_seg.root()).size.height.0 - dim_xs).abs() <= 0.5);
        assert!((w.node_screen_rect(custom_seg.root()).size.height.0 - dim_sm).abs() <= 0.5);
        for (idx, &btn) in icon_seg.buttons().iter().enumerate() {
            assert_eq!(w.a11y_role(btn), Some(accesskit::Role::RadioButton));
            let r = w.node_screen_rect(btn);
            assert!((r.size.width.0 - inner_xs).abs() <= 0.5);
            assert!((r.size.height.0 - inner_xs).abs() <= 0.5);
            let expected_tip = ["Grid tip", "Layers tip", "Flame tip"][idx];
            assert_eq!(w.tooltip(btn), Some(expected_tip));
            let ic = w.first_child(btn).expect("icon child");
            let tint = w.image_content(ic).expect("icon img").tint;
            assert_eq!(
                tint,
                if idx == 0 {
                    theme.palette.text_primary
                } else {
                    theme.palette.text_muted
                }
            );
        }
        for (idx, &btn) in custom_seg.buttons().iter().enumerate() {
            assert_eq!(w.a11y_role(btn), Some(accesskit::Role::RadioButton));
            let r = w.node_screen_rect(btn);
            assert!((r.size.width.0 - inner_sm).abs() <= 0.5);
            assert!((r.size.height.0 - inner_sm).abs() <= 0.5);
            assert_eq!(w.first_child(btn), Some(custom_bars[idx]));
        }
    }

    let b2_rect = app
        .window(win)
        .unwrap()
        .node_screen_rect(icon_seg.buttons()[2]);
    let b2_pt = LogicalPoint::new(
        px(b2_rect.origin.x.0 + b2_rect.size.width.0 * 0.5),
        px(b2_rect.origin.y.0 + b2_rect.size.height.0 * 0.5),
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: b2_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: b2_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(icon_events.borrow().as_slice(), &[2]);

    {
        let w = app.window_mut(win).unwrap();
        assert!(!icon_seg.set_selected(w, 0, &theme));
        assert!(icon_seg.set_selected(w, 2, &theme));
        assert!(!icon_seg.set_selected(w, 2, &theme));
        assert!(custom_seg.set_selected(w, 0, &theme));
    }
    let step = app.step_window(win, 16.0).expect("switch step");
    assert!(!step.did_layout);
    assert_eq!(count_window_nodes(app.window(win).unwrap()), baseline_nodes);

    {
        let w = app.window(win).unwrap();
        assert_eq!(icon_seg.selected(), 2);
        let icon_capsule = w.first_child(icon_seg.root()).unwrap();
        assert_eq!(
            w.visual_style(icon_capsule).unwrap().background,
            theme.palette.control
        );
        assert!(
            w.visual_style(icon_seg.buttons()[2])
                .unwrap()
                .background
                .is_transparent()
        );
        assert!(
            w.visual_style(icon_seg.buttons()[0])
                .unwrap()
                .background
                .is_transparent()
        );
        let ic0 = w.first_child(icon_seg.buttons()[0]).unwrap();
        let ic2 = w.first_child(icon_seg.buttons()[2]).unwrap();
        assert_eq!(w.image_content(ic0).unwrap().tint, theme.palette.text_muted);
        assert_eq!(
            w.image_content(ic2).unwrap().tint,
            theme.palette.text_primary
        );
        assert_eq!(custom_seg.selected(), 0);
        let custom_capsule = w.first_child(custom_seg.root()).unwrap();
        assert_eq!(
            w.visual_style(custom_capsule).unwrap().background,
            theme.palette.control
        );
        assert!(
            w.visual_style(custom_seg.buttons()[0])
                .unwrap()
                .background
                .is_transparent()
        );
        assert!(
            w.visual_style(custom_seg.buttons()[1])
                .unwrap()
                .background
                .is_transparent()
        );
    }

    let _ = app
        .window_mut(win)
        .unwrap()
        .focus_node(custom_seg.buttons()[0], true);
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::ArrowRight,
            state: ui::event::KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::End,
            state: ui::event::KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    assert_eq!(custom_events.borrow().as_slice(), &[1, 2]);

    {
        let w = app.window_mut(win).unwrap();
        let root_node = custom_seg.root();
        w.remove_node(root_node);
        assert!(!custom_seg.set_selected(w, 1, &theme));
    }
}

#[test]
fn button_and_icon_button_loading_spinner_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "btn-loading-spinner",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();

    let (mut btn_icon, mut btn_plain, mut ib_surf, mut ib_tint) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(6.0)),
        );
        let bi = Button::new("Save")
            .leading_icon(IconName::Check)
            .loading(true)
            .mount(&mut ctx, root);
        let bp = Button::new("Plain").mount(&mut ctx, root);
        let is = IconButton::new(IconName::Refresh, "Reload")
            .loading(true)
            .mount(&mut ctx, root);
        let it = IconButton::new(IconName::Refresh, "ReloadTint")
            .style(IconButtonStyle::TintOnly)
            .loading(true)
            .mount(&mut ctx, root);
        (bi, bp, is, it)
    };

    app.step_window(win, 16.0).expect("step");

    let w = app.window_mut(win).expect("win");
    let bi_slot = w.first_child(btn_icon.root()).unwrap();
    assert!(btn_icon.loading());
    assert!(w.first_child(bi_slot).is_some());

    assert!(btn_icon.set_tone(w, ButtonTone::Primary, &theme));
    assert!(btn_icon.set_active(w, true, &theme));
    assert!(btn_icon.set_disabled(w, true, &theme));
    assert!(btn_icon.set_disabled(w, false, &theme));
    assert!(w.first_child(bi_slot).is_some());

    assert!(btn_icon.set_loading(w, false, &theme));
    assert!(!btn_icon.loading());
    assert!(w.first_child(bi_slot).is_none());

    let bp_slot = w.first_child(btn_plain.root()).unwrap();
    assert!(btn_plain.set_loading(w, true, &theme));
    assert!(w.first_child(bp_slot).is_some());
    assert!(btn_plain.set_loading(w, false, &theme));
    assert!(w.first_child(bp_slot).is_none());

    w.create_box(bp_slot, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    assert!(w.first_child(bp_slot).is_some());
    assert!(btn_plain.set_tone(w, ButtonTone::Danger, &theme));
    assert!(w.first_child(bp_slot).is_none());

    let is_slot = w.children(ib_surf.root())[1];
    assert!(ib_surf.loading());
    assert!(w.first_child(is_slot).is_some());
    assert!(ib_surf.set_tone(w, ButtonTone::Buy, &theme));
    assert!(ib_surf.set_active(w, true, &theme));
    assert!(ib_surf.set_disabled(w, true, &theme));
    assert!(ib_surf.set_loading(w, false, &theme));
    assert!(w.first_child(is_slot).is_none());
    assert!(ib_surf.set_loading(w, true, &theme));
    assert!(w.first_child(is_slot).is_some());
    assert!(ib_surf.set_loading(w, false, &theme));

    let it_slot = w.children(ib_tint.root())[1];
    assert!(ib_tint.loading());
    assert!(w.first_child(it_slot).is_some());
    assert!(ib_tint.set_tone(w, ButtonTone::Danger, &theme));
    assert!(ib_tint.set_active(w, true, &theme));
    assert!(ib_tint.set_disabled(w, true, &theme));
    assert!(ib_tint.set_loading(w, false, &theme));
    assert!(w.first_child(it_slot).is_none());
    w.create_box(it_slot, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    assert!(ib_tint.set_active(w, false, &theme));
    assert!(w.first_child(it_slot).is_none());
}

fn mount_card_body(c: &mut UiContext<'_>, p: NodeId) {
    c.mount_box(
        p,
        LayoutStyle::default().size(px(120.0), px(40.0)),
        VisualStyle::default(),
    );
}

#[test]
fn persistent_hover_card_and_popover_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "persistent-hover-card",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();
    let mut reduced_theme = (*theme).clone();
    reduced_theme.config.reduce_motion = true;

    let (
        anchor_a,
        anchor_b,
        dead_anchor,
        mut pop_default,
        mut pop_sized,
        mut hc_default,
        mut hc_sized,
    ) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(24.0), px(0.0)),
        );
        let aa = Button::new("AnchorA").mount(&mut ctx, root).root();
        let ab = Button::new("AnchorB").mount(&mut ctx, root).root();
        let da = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        );
        ctx.remove_node(da);

        let pd = Popover::new().mount_persistent(&mut ctx, mount_card_body);
        let ps = Popover::new()
            .width(px(220.0))
            .padding(LogicalEdges::all(px(10.0)))
            .animate_enter(false)
            .mount_persistent(&mut ctx, mount_card_body);
        let hd = HoverCard::new().mount_persistent(&mut ctx, mount_card_body);
        let hs = HoverCard::new()
            .width(px(200.0))
            .padding(LogicalEdges::all(px(8.0)))
            .animate_enter(false)
            .mount_persistent(&mut ctx, mount_card_body);
        (aa, ab, da, pd, ps, hd, hs)
    };

    {
        let w = app.window_mut(win).expect("win");
        assert!(w.is_alive(hc_default.root()));
        assert!(!hc_default.is_visible());
        assert!(w.is_alive(pop_default.root()));
        assert!(!pop_default.is_visible());

        hc_default.hide(w, &theme);
        hc_default.show_anchored(w, dead_anchor, &theme);
        assert!(!hc_default.is_visible());

        hc_default.show_anchored(w, anchor_a, &theme);
        assert!(hc_default.is_visible());
        pop_default.show_anchored(w, anchor_a, &theme);
        assert!(pop_default.is_visible());
    }

    app.step_window(win, 16.0).expect("layout persistent cards");

    {
        let w = app.window_mut(win).expect("win");
        hc_default.show_anchored(w, anchor_b, &theme);
        assert!(hc_default.is_visible());
        hc_default.hide(w, &theme);
        assert!(!hc_default.is_visible());

        hc_default.show_anchored(w, anchor_a, &reduced_theme);
        assert!(hc_default.is_visible());
        hc_default.hide(w, &reduced_theme);
        assert!(!hc_default.is_visible());

        w.set_reduce_motion(true);
        hc_default.show_anchored(w, anchor_a, &theme);
        assert!(hc_default.is_visible());
        hc_default.hide(w, &theme);
        assert!(!hc_default.is_visible());
        w.set_reduce_motion(false);

        hc_default.apply_theme(w, &reduced_theme);
        hc_default.show_anchored(w, anchor_a, &theme);
        assert!(hc_default.is_visible());
        let hd_root = hc_default.root();
        w.remove_node(hd_root);
        hc_default.hide(w, &theme);
        hc_default.show_anchored(w, anchor_a, &theme);
        hc_default.apply_theme(w, &theme);
        hc_default.unmount(w);
        assert!(!hc_default.is_visible());

        hc_sized.show_anchored(w, anchor_a, &theme);
        assert!(hc_sized.is_visible());
        hc_sized.hide(w, &theme);
        assert!(!hc_sized.is_visible());
        let hs_root = hc_sized.root();
        hc_sized.unmount(w);
        assert!(!w.is_alive(hs_root));
        assert!(!hc_sized.is_visible());
        hc_sized.unmount(w);

        pop_default.hide(w, &theme);
        pop_default.apply_theme(w, &theme);
        pop_default.unmount(w);
        pop_sized.show_anchored(w, anchor_b, &theme);
        pop_sized.hide(w, &theme);
        pop_sized.unmount(w);
    }
}

#[test]
fn combobox_query_edge_paths_and_virtual_list_hover_scrollbar() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "combo-vl-edge",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();

    let (mut combo_h, vl_h) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let ch = Combobox::new(
            vec![
                SelectOption::new("btc", "Bitcoin"),
                SelectOption::new("eth", "Ethereum"),
                SelectOption::new("sol", "Solana"),
            ],
            Some(0),
        )
        .mount(&mut ctx, root);

        let vl_model = VirtualListModel::uniform(20, px(24.0), px(72.0));
        let vh = VirtualList::new("hover-sb").mount(&mut ctx, root, None, None);
        vh.sync_rows(&mut ctx, &vl_model, |ctx, slot, idx| {
            ctx.mount_text(
                slot,
                SmolStr::new(format!("row {idx}")),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });
        (ch, vh)
    };

    app.step_window(win, 16.0).expect("layout");

    let vl_thumb = vl_h.scrollbar().thumb();
    let vl_rect = app.window(win).unwrap().node_rect(vl_h.root()).unwrap();
    let edge_pt = LogicalPoint::new(
        px(vl_rect.origin.x.0 + vl_rect.size.width.0 - 4.0),
        px(vl_rect.origin.y.0 + vl_rect.size.height.0 * 0.5),
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: edge_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 150.0).expect("expand settle");
    assert!(vl_h.scrollbar().is_expanded());
    assert_eq!(
        app.window(win).unwrap().node_motion(vl_thumb).opacity,
        Some(0.9)
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(1.0), px(1.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 150.0).expect("collapse settle");
    assert!(!vl_h.scrollbar().is_expanded());
    assert_eq!(
        app.window(win).unwrap().node_motion(vl_thumb).opacity,
        Some(0.45)
    );

    let st_node = {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.open(w, false));
        w.focused_node().unwrap()
    };
    app.step_window(win, 16.0).expect("combo open");
    {
        let w = app.window_mut(win).unwrap();
        w.set_editor_text(st_node, "eth");
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.step_window(win, 16.0).expect("combo sync editor diff");

    {
        let w = app.window_mut(win).unwrap();
        let root_node = w.root();
        w.reparent(st_node, root_node).unwrap();
        assert!(combo_h.close(w));
        assert!(w.is_alive(st_node));
        assert_eq!(w.focused_node(), Some(st_node));
    }
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyS,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some(SmolStr::new_static("s")),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        w.remove_node(st_node);
    }
    app.step_window(win, 200.0).expect("combo exit settle");

    let (panel2, st_node2) = {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.open(w, false));
        (w.top_popup_root().unwrap(), w.focused_node().unwrap())
    };
    app.step_window(win, 16.0).expect("combo reopen");
    let scroll_child = app.window(win).unwrap().children(panel2)[1];
    let panel_pt = center_of(&app, win, scroll_child);
    {
        let w = app.window_mut(win).unwrap();
        w.remove_node(st_node2);
    }
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: panel_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        let _ = combo_h.close(w);
    }
    app.step_window(win, 200.0).expect("combo close2");
}

#[test]
fn brand_loader_api_clamping_a11y_fallback_leaf_guard_and_motion_slot_coverage() {
    let slot = GpuMotionSlot::from_snapshot_scaled(
        NodeMotionSnapshot {
            custom_scalar: Some(0.65),
            ..NodeMotionSnapshot::IDENTITY
        },
        Vec2::ZERO,
        1.0,
    );
    assert!((slot.custom_scalar() - 0.65).abs() < 1e-6);
    assert_eq!(slot.without_paint_overrides().custom_scalar(), 0.0);
    assert_eq!(slot.without_opacity_and_overrides().custom_scalar(), 0.0);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "brand-loader-controls-cov",
            LogicalSize::new(px(360.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let (clamped_loader, raw_unanimated, raw_zero) = {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(0.0)));

        let clamped = BrandLoader::new(px(4.0)).mount(&mut ctx, root);
        BrandLoader::new(px(24.0)).mount(&mut ctx, root);

        let raw_unanimated = ctx
            .window
            .mount_brand_loader(root, LayoutStyle::default().size(px(28.0), px(28.0)))
            .expect("raw mount");

        let raw_zero = ctx
            .window
            .mount_brand_loader(root, LayoutStyle::default().size(px(0.0), px(0.0)))
            .expect("zero mount");
        ctx.window.animate_scalar_phase_locked(
            Some(raw_zero),
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            1.8,
            Easing::Linear,
        );

        assert_eq!(
            ctx.window
                .create_box(clamped, LayoutStyle::default(), VisualStyle::default()),
            Err(NodeError::LeafParent)
        );

        (clamped, raw_unanimated, raw_zero)
    };

    app.step_window(win, 16.0).expect("step");

    let scene = app.inspect_scene(win).expect("scene");
    assert_eq!(scene.brand_loader_count, 3);

    let dom = app.dump_dom(win);
    assert_eq!(dom.iter().filter(|n| n.kind == "BrandLoader").count(), 4);

    {
        let w = app.window(win).unwrap();
        let rect = w.node_screen_rect(clamped_loader);
        assert_eq!(rect.size.width, px(16.0));
        assert_eq!(rect.size.height, px(16.0));
        assert!(w.is_alive(raw_zero));
    }

    app.activate_a11y(win);
    let upd = app.take_a11y_update(win).expect("a11y update");
    let raw_a11y_id = accesskit::NodeId(raw_unanimated.to_bits() + 1);
    let raw_node = upd
        .nodes
        .iter()
        .find(|(id, _)| *id == raw_a11y_id)
        .map(|(_, n)| n)
        .expect("unanimated BrandLoader a11y node");
    assert_eq!(raw_node.role(), accesskit::Role::ProgressIndicator);
}
