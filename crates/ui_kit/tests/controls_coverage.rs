use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui_core::{
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::PopupSide,
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    tree::{NodeId, ScrollAxes},
};
use ui_kit::prelude::*;

fn center_of(app: &HeadlessApp, win: ui_core::tree::WindowId, node: NodeId) -> LogicalPoint {
    let g = app
        .window(win)
        .unwrap()
        .tree
        .geometry(node)
        .unwrap()
        .world_rect;
    LogicalPoint::new(
        px(g.origin.x.value() + g.size.width.value() * 0.5),
        px(g.origin.y.value() + g.size.height.value() * 0.5),
    )
}

#[test]
fn buttons_icon_buttons_segmented_and_feedback_full_coverage() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "btn-feedback-cov",
            LogicalSize::new(px(720.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let seg_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let alert_closed = Rc::new(Cell::new(0u32));
    let sp = Rc::clone(&seg_picks);
    let ac = Rc::clone(&alert_closed);

    let (plain_btn, seg_nodes, seg_mount_nodes, alert_node, picker_mount_nodes) = {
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
            .focused_ring(true)
            .tabular(true)
            .mount(&mut ctx, root);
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
        Button::new("Load").loading(true).mount(&mut ctx, root);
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

        SegmentedControl::new(vec![SegmentedOption::new("only", "Only")], 0)
            .size(ControlSize::Sm)
            .mount(&mut ctx, root);
        let (_, sm_nodes) = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let (_, s_nodes) = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
                SegmentedOption::new("c", "C"),
            ],
            1,
        )
        .mount_with(&mut ctx, root, move |i| sp.borrow_mut().push(i));

        for tone in [
            BadgeTone::Neutral,
            BadgeTone::Accent,
            BadgeTone::Up,
            BadgeTone::Down,
            BadgeTone::Warning,
            BadgeTone::Danger,
            BadgeTone::Info,
        ] {
            let mut b = Badge::new("B").tone(tone).live_dot(true).pulse(true);
            b.tabular = tone == BadgeTone::Neutral;
            b.mount(&mut ctx, root);
            ProgressBar::new(0.5)
                .tone(tone)
                .height(px(6.0))
                .mount(&mut ctx, root);
        }
        ProgressBar::new(0.0).mount(&mut ctx, root);
        ProgressBar::new(0.4)
            .indeterminate(true)
            .mount(&mut ctx, root);

        RatioBar::new(0.0).height(px(6.0)).mount(&mut ctx, root);
        RatioBar::new(0.5).mount(&mut ctx, root);
        RatioBar::new(1.0).mount(&mut ctx, root);

        Spinner::new(px(14.0)).mount(&mut ctx, root);
        Spinner::new(px(14.0))
            .color(Color::WHITE)
            .animated(false)
            .mount(&mut ctx, root);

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
        let alert_close_box = AlertBanner::new("Closable", AlertTone::Info).mount_with_close(
            &mut ctx,
            root,
            move || ac.set(ac.get() + 1),
        );

        let (_, p_nodes) = ColorPicker::from_series(&ctx, 1).mount(&mut ctx, root);
        (b_plain, s_nodes, sm_nodes, alert_close_box, p_nodes)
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

    let p0 = center_of(&app, win, picker_mount_nodes[0]);
    app.click(win, p0.x.value(), p0.y.value());

    let close_icon_btn = {
        let w = app.window(win).unwrap();
        let mut child = w.tree.first_child(alert_node).unwrap();
        while let Some(next) = w.tree.next_sibling(child) {
            child = next;
        }
        child
    };
    let acp = center_of(&app, win, close_icon_btn);
    app.click(win, acp.x.value(), acp.y.value());
    assert_eq!(alert_closed.get(), 1);
}

#[test]
fn menu_tabs_select_and_virtual_list_full_coverage() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "menu-select-tabs-cov",
            LogicalSize::new(px(760.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let menu_act = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let tab_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let sel_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let vl_scrolls = Rc::new(RefCell::new(Vec::<f32>::new()));

    let ma = Rc::clone(&menu_act);
    let tp = Rc::clone(&tab_picks);
    let sp = Rc::clone(&sel_picks);
    let vs = Rc::clone(&vl_scrolls);

    let (
        menu_node1,
        menu_node2,
        menu_item_nodes,
        menu_mount_nodes,
        menu_pid1,
        menu_pid2,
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

        let _ = MenuItem::Separator
            .with_shortcut("X")
            .with_icon(IconName::Close)
            .with_tone(MenuTone::Danger)
            .with_disabled(true);

        let items = vec![
            MenuItem::Header(SmolStr::new_static("HDR")),
            MenuItem::action("def", "Default")
                .with_shortcut("Ctrl+D")
                .with_icon(IconName::Copy)
                .with_tone(MenuTone::Default),
            MenuItem::action("buy", "Buy").with_tone(MenuTone::Buy),
            MenuItem::action("sell", "Sell").with_tone(MenuTone::Sell),
            MenuItem::action("del", "Delete")
                .with_tone(MenuTone::Danger)
                .with_disabled(true),
            MenuItem::Separator,
        ];
        let win_root = ctx.root();
        let (m_root1, m_pid1, m_nodes) =
            ContextMenu::new(items.clone(), LogicalPoint::new(px(10.0), px(10.0)))
                .width(px(180.0))
                .highlighted(Some(1))
                .animate_enter(false)
                .mount_with(&mut ctx, win_root, move |id| ma.borrow_mut().push(id), None);
        let (m_root2, m_pid2, mm_nodes) = ContextMenu::new(
            vec![MenuItem::action("ok", "Ok")],
            LogicalPoint::new(px(210.0), px(10.0)),
        )
        .mount(&mut ctx, win_root, None);

        TabBar::new(vec![TabItem::new("one", "One")], 0)
            .style(TabStyle::Segmented)
            .mount_with(&mut ctx, root, |_| {});
        TabBar::new(
            vec![
                TabItem::new("a", "A").badge("1"),
                TabItem::new("b", "B").badge("2"),
            ],
            0,
        )
        .style(TabStyle::CompactPanel)
        .mount(&mut ctx, root);
        TabBar::new(vec![TabItem::new("a", "A"), TabItem::new("b", "B")], 1)
            .style(TabStyle::Segmented)
            .mount(&mut ctx, root);
        let (_, t_nodes) = TabBar::new(
            vec![
                TabItem::new("a", "A").badge("3"),
                TabItem::new("b", "B").badge("4"),
                TabItem::new("c", "C"),
            ],
            1,
        )
        .style(TabStyle::Underline)
        .mount_with(&mut ctx, root, move |i| tp.borrow_mut().push(i));

        let s_empty_trig = Select::new(vec![], None)
            .placeholder("None")
            .size(ControlSize::Xs)
            .width(px(120.0))
            .popup_min_width(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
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
        .mount(&mut ctx, root);
        let s_trig = Select::new(
            vec![
                SelectOption::new("a", "Alpha").meta("m1"),
                SelectOption::new("b", "Beta"),
            ],
            None,
        )
        .mount_with(&mut ctx, root, move |i| sp.borrow_mut().push(i));
        let s_custom_trig = Select::new(
            vec![
                SelectOption::new("c1", "One"),
                SelectOption::new("c2", "Two"),
            ],
            Some(0),
        )
        .mount(&mut ctx, root);
        ctx.set_a11y(
            s_custom_trig,
            accesskit::Role::ComboBox,
            SmolStr::new_static("Custom Label"),
            Some(SmolStr::new_static("One")),
        );

        let mut vl_empty = VirtualListModel::uniform(0, px(24.0), px(100.0));
        vl_empty.keep_on_newest = true;
        vl_empty.set_count(0, px(24.0));
        VirtualList::default().mount(&mut ctx, root, &vl_empty, None, |_, _, _| {});
        VirtualList::new("empty-named")
            .empty_title("Nothing here")
            .mount(&mut ctx, root, &vl_empty, None, |_, _, _| {});

        let mut vl_model = VirtualListModel::uniform(20, px(24.0), px(72.0));
        assert!(vl_model.scroll_by(40.0));
        vl_model.set_count(25, px(24.0));
        let (vl_r, _, _) = VirtualList::new("rows")
            .separators(true)
            .interactive_rows(true)
            .mount(
                &mut ctx,
                root,
                &vl_model,
                Some(Rc::new(RefCell::new(move |dy| vs.borrow_mut().push(dy)))),
                |ctx, slot, r| {
                    ctx.mount_text(
                        slot,
                        SmolStr::new(format!("r{r}")),
                        TextRole::Body,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                },
            );
        VirtualList::new("no-sep")
            .separators(false)
            .interactive_rows(false)
            .mount(&mut ctx, root, &vl_model, None, |_, _, _| {});

        (
            m_root1,
            m_root2,
            m_nodes,
            mm_nodes,
            m_pid1,
            m_pid2,
            t_nodes,
            s_empty_trig,
            sm_trig,
            s_trig,
            s_custom_trig,
            vl_r,
        )
    };

    app.step_window(win, 16.0).expect("step");

    let m0 = center_of(&app, win, menu_item_nodes[0]);
    app.click(win, m0.x.value(), m0.y.value());
    assert_eq!(menu_act.borrow().as_slice(), &[SmolStr::new_static("def")]);
    let mm0 = center_of(&app, win, menu_mount_nodes[0]);
    app.click(win, mm0.x.value(), mm0.y.value());

    {
        let w = app.window_mut(win).unwrap();
        for pid in [menu_pid1, menu_pid2] {
            w.interaction.popups.discard(pid);
        }
        for n in [menu_node1, menu_node2] {
            if w.tree.is_alive(n) {
                w.remove_node(n);
            }
        }
    }
    app.step_window(win, 16.0).expect("menus closed");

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
    assert!(app.window(win).unwrap().interaction.popups.is_empty());

    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, sel_mount_trigger, true);
    }
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 16.0).expect("mount select open");
    assert!(!app.window(win).unwrap().interaction.popups.is_empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 160.0).expect("mount select exit");
    assert!(app.window(win).unwrap().interaction.popups.is_empty());

    let stp = center_of(&app, win, sel_trigger);
    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel open");
    assert!(!app.window(win).unwrap().interaction.popups.is_empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, sel_trigger, true);
    }
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 160.0)
        .expect("sel keyboard toggle close");
    assert!(app.window(win).unwrap().interaction.popups.is_empty());

    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel reopen");
    assert!(!app.window(win).unwrap().interaction.popups.is_empty());
    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 160.0)
        .expect("sel owner click dismiss");
    assert!(app.window(win).unwrap().interaction.popups.is_empty());

    app.click(win, stp.x.value(), stp.y.value());
    app.step_window(win, 16.0).expect("sel reopen pick");
    let open_list = app
        .window(win)
        .unwrap()
        .interaction
        .popups
        .top()
        .unwrap()
        .root;
    let first_opt = app
        .window(win)
        .unwrap()
        .tree
        .first_child(open_list)
        .unwrap();
    let fop = center_of(&app, win, first_opt);
    app.click(win, fop.x.value(), fop.y.value());
    app.step_window(win, 160.0).expect("sel pick exit");
    assert_eq!(sel_picks.borrow().as_slice(), &[1, 0, 0]);

    let sc_pt = center_of(&app, win, sel_custom_a11y_trigger);
    app.click(win, sc_pt.x.value(), sc_pt.y.value());
    app.step_window(win, 16.0).expect("custom select open");
    let custom_list = app
        .window(win)
        .unwrap()
        .interaction
        .popups
        .top()
        .unwrap()
        .root;
    let second_opt = app
        .window(win)
        .unwrap()
        .tree
        .last_child(custom_list)
        .unwrap();
    let sop = center_of(&app, win, second_opt);
    app.click(win, sop.x.value(), sop.y.value());
    app.step_window(win, 160.0).expect("custom select exit");
    {
        let rare = app
            .window(win)
            .unwrap()
            .tree
            .rare(sel_custom_a11y_trigger)
            .unwrap();
        assert_eq!(rare.a11y_label.as_deref(), Some("Custom Label"));
        assert_eq!(rare.a11y_value.as_deref(), Some("Two"));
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
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "nav-ov-tog-md",
            LogicalSize::new(px(900.0), px(1800.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let scroll_fracs = Rc::new(RefCell::new(Vec::<f32>::new()));
    let split_v_ratios = Rc::new(RefCell::new(Vec::<f32>::new()));
    let radio_vals = Rc::new(RefCell::new(Vec::<usize>::new()));
    let slider_vals = Rc::new(RefCell::new(Vec::<f32>::new()));
    let dialog_events = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let toast_dismissed = Rc::new(RefCell::new(Vec::<usize>::new()));
    let md_links = Rc::new(RefCell::new(Vec::<SmolStr>::new()));

    let sf = Rc::clone(&scroll_fracs);
    let svr = Rc::clone(&split_v_ratios);
    let rv = Rc::clone(&radio_vals);
    let slv = Rc::clone(&slider_vals);
    let de1 = Rc::clone(&dialog_events);
    let de2 = Rc::clone(&dialog_events);
    let td = Rc::clone(&toast_dismissed);
    let ml = Rc::clone(&md_links);

    let (
        scroll_h_no_bar,
        scroll_h_short,
        scroll_h_drag,
        sash_v,
        sash_h_mount,
        tree_mount_nodes,
        tree_with_nodes,
        radio_nodes,
        radio_mount_nodes,
        slider_node,
        slider_mount_node,
        md_root,
    ) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(6.0)))
                .gap(px(0.0), px(4.0)),
        );

        let sh_no_bar_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(20.0)),
            VisualStyle::default(),
        );
        let sh_no_bar = ScrollArea::default()
            .axes(ScrollAxes::Horizontal)
            .mount_with_handle(&mut ctx, sh_no_bar_host, None);
        let (_, _) = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(120.0), px(30.0)))
            .scrollbar(0.4, 0.2)
            .mount(&mut ctx, root);
        let sh_short = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(120.0), px(30.0)))
            .mount_with_handle(&mut ctx, root, None);
        let sh_drag = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .size(px(120.0), px(50.0))
                    .flex_shrink(0.0),
            )
            .mount_with_handle(
                &mut ctx,
                root,
                Some(Rc::new(RefCell::new(move |f| sf.borrow_mut().push(f)))),
            );

        let sp_v_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(80.0)),
            VisualStyle::default(),
        );
        let (_, _, sv_node, _) =
            SplitPane::vertical(0.4)
                .mount_with(&mut ctx, sp_v_host, move |r| svr.borrow_mut().push(r));
        let sp_h_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(40.0)),
            VisualStyle::default(),
        );
        let (_, _, sh_node, _) = SplitPane::horizontal(0.5).mount(&mut ctx, sp_h_host);

        let (_, tm_nodes) = TreeView::new(vec![
            TreeItem::branch(
                "b1",
                "Closed",
                false,
                vec![
                    TreeItem::leaf("l1", "Leaf")
                        .with_meta("m")
                        .with_selected(true),
                ],
            ),
            TreeItem::leaf("l2", "Leaf2")
                .with_meta("m2")
                .with_selected(true),
        ])
        .mount(&mut ctx, root);
        let (_, tw_nodes) = TreeView::new(vec![
            TreeItem::branch("b2", "OpenBranch", false, vec![TreeItem::leaf("c1", "C1")]),
            TreeItem::leaf("l3", "Leaf3"),
        ])
        .mount_with(&mut ctx, root, |_| {}, |_| {});

        Checkbox::new("Bounce", CheckState::Checked)
            .animate_bounce(true)
            .mount_with(&mut ctx, root, || {});
        Checkbox::new("DisChk", CheckState::Indeterminate)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});
        Switch::new(false)
            .disabled(true)
            .animate_from(true)
            .mount_with(&mut ctx, root, || {});
        Switch::new(true)
            .animate_from(true)
            .mount_with(&mut ctx, root, || {});
        Switch::new(false)
            .animate_from(false)
            .mount_with(&mut ctx, root, || {});

        RadioGroup::new(vec![RadioOption::new("x", "X")], 0)
            .vertical()
            .disabled(true)
            .mount(&mut ctx, root);
        let (_, rm_nodes) = RadioGroup::new(
            vec![RadioOption::new("x", "X"), RadioOption::new("y", "Y")],
            0,
        )
        .mount(&mut ctx, root);
        let (_, r_nodes) = RadioGroup::new(
            vec![
                RadioOption::new("a", "A"),
                RadioOption::new("b", "B"),
                RadioOption::new("c", "C"),
            ],
            1,
        )
        .vertical()
        .mount_with(&mut ctx, root, move |i| rv.borrow_mut().push(i));

        Slider::new(0.0)
            .disabled(true)
            .label("DisSlider")
            .mount(&mut ctx, root);
        let sm_node = Slider::new(0.3).step(0.1).mount(&mut ctx, root);
        let s_node = Slider::new(0.5)
            .step(0.1)
            .width(px(140.0))
            .label("Lev")
            .mount_with(&mut ctx, root, move |v| slv.borrow_mut().push(v));

        let md = MarkdownView::new(
            "# H1\n## H2\n### H3\n\n> Quoted *italic* ~~strike~~ `code` line1\nline2  \nline3\n\n1. First\n2. Second\n\n- Bullet\n\n```rust\nlet x = 1;\n```\n\n---\n\n[Link1](https://a.test) and [Link2](https://b.test)\n\n<!-- html -->\n\n| A | B |\n|---|---|\n| 1 | 2 |\n",
        )
        .compact(false)
        .mount_with_links(&mut ctx, root, move |u| ml.borrow_mut().push(u));

        (
            sh_no_bar, sh_short, sh_drag, sv_node, sh_node, tm_nodes, tw_nodes, r_nodes, rm_nodes,
            s_node, sm_node, md,
        )
    };

    app.step_window(win, 16.0).expect("step");

    {
        let w = app.window_mut(win).unwrap();
        assert!(!scroll_h_no_bar.sync_scrollbar(w));
        assert!(!scroll_h_short.sync_scrollbar(w));
        let mut fake = scroll_h_short;
        w.scroll.remove_node(fake.viewport);
        assert!(!fake.sync_scrollbar(w));
        assert!(!fake.set_scroll_fraction(w, 0.5));
        w.remove_node(fake.viewport);
        assert!(!fake.sync_scrollbar(w));
        fake.thumb = Some(fake.viewport);
        assert!(!fake.sync_scrollbar(w));
    }

    let trk = scroll_h_drag.track.unwrap();
    let trk_p = center_of(&app, win, trk);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: trk_p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(trk_p.x, px(trk_p.y.value() + 10.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::PointerCancel);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: trk_p,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!scroll_fracs.borrow().is_empty());

    let svp = center_of(&app, win, sash_v);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: svp,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(svp.x, px(svp.y.value() + 15.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(svp.x, px(svp.y.value() + 15.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::PointerCancel);
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, sash_v, true);
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyA, Modifiers::empty());
    assert!(!split_v_ratios.borrow().is_empty());

    let sh_p = center_of(&app, win, sash_h_mount);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: sh_p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sh_p.x.value() + 14.0), sh_p.y),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sh_p.x.value() + 14.0), sh_p.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, sash_h_mount, true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());

    let tm0 = center_of(&app, win, tree_mount_nodes[0]);
    app.click(win, tm0.x.value(), tm0.y.value());
    let tm1 = center_of(&app, win, tree_mount_nodes[1]);
    app.click(win, tm1.x.value(), tm1.y.value());
    for &tn in &tree_with_nodes {
        let p = center_of(&app, win, tn);
        app.click(win, p.x.value(), p.y.value());
    }

    let rm0 = center_of(&app, win, radio_mount_nodes[0]);
    app.click(win, rm0.x.value(), rm0.y.value());
    let r0 = center_of(&app, win, radio_nodes[0]);
    app.click(win, r0.x.value(), r0.y.value());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    assert!(!radio_vals.borrow().is_empty());

    let sm_p = center_of(&app, win, slider_mount_node);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: sm_p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sm_p.x.value() + 20.0), sm_p.y),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sm_p.x.value() + 20.0), sm_p.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, slider_mount_node, true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    let sl_p = center_of(&app, win, slider_node);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: sl_p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: sl_p,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::PointerCancel);
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, slider_node, true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    assert!(slider_vals.borrow().len() >= 4);

    let link_node = {
        let w = app.window(win).unwrap();
        let mut found = None;
        let mut cur = w.tree.first_child(md_root);
        while let Some(c) = cur {
            if let Some(txt) = w.texts.get(c)
                && txt.text.contains("Link1")
            {
                found = Some(c);
                break;
            }
            cur = w.tree.next_sibling(c);
        }
        found.expect("markdown link node")
    };
    let lp = center_of(&app, win, link_node);
    app.click(win, lp.x.value(), lp.y.value());
    assert_eq!(md_links.borrow().len(), 1);

    let (tip_tuple, pop_tuple, dlg_scrim, dlg_modal, dlg_pid, toast_host) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let win_root = ctx.root();
        let anchor = LogicalRect::new(px(100.0), px(100.0), px(80.0), px(24.0));
        for side in [
            PopupSide::Top,
            PopupSide::Bottom,
            PopupSide::Left,
            PopupSide::Right,
        ] {
            let anim = matches!(side, PopupSide::Left | PopupSide::Right);
            Tooltip::new("Tip", anchor)
                .side(side)
                .animate_enter(anim)
                .mount(&mut ctx, win_root);
            Popover::new(anchor, px(120.0))
                .side(side)
                .animate_enter(anim)
                .mount(&mut ctx, win_root, None);
        }
        let tip = Tooltip::new("AnimTip", anchor)
            .side(PopupSide::Top)
            .mount(&mut ctx, win_root);
        let pop = Popover::new(anchor, px(120.0))
            .side(PopupSide::Bottom)
            .mount(&mut ctx, win_root, None);

        let (_, _, nd_pid) = Dialog::new("NonDismiss")
            .width(px(300.0))
            .dismissible(false)
            .show_confirm(false)
            .animate_enter(false)
            .cancel_label("Close")
            .mount_with(&mut ctx, win_root, || {}, || {}, None);
        ctx.window.interaction.popups.discard(nd_pid);
        let (scrim, modal, _, pid) = Dialog::new("FullDlg")
            .description("Desc")
            .confirm_label("Yes", ButtonTone::Primary)
            .cancel_label("No")
            .width(px(320.0))
            .dismissible(true)
            .mount_full(
                &mut ctx,
                win_root,
                move || de1.borrow_mut().push("confirm"),
                move || de2.borrow_mut().push("cancel"),
                None,
            );

        ToastStack::new(vec![
            ToastItem::new("T1", AlertTone::Info).id("t1").detail("d1"),
            ToastItem::new("T2", AlertTone::Success),
            ToastItem::new("T3", AlertTone::Warning),
            ToastItem::new("T4", AlertTone::Danger),
        ])
        .animate_enter(false)
        .mount(&mut ctx, win_root);
        let t_host = ToastStack::new(vec![ToastItem::new("DismissMe", AlertTone::Danger)])
            .mount_with(&mut ctx, win_root, move |i| td.borrow_mut().push(i));
        (tip, pop, scrim, modal, pid, t_host)
    };
    app.step_window(win, 16.0).expect("overlays mounted");

    let (hdr_close, cancel_btn, confirm_btn) = {
        let w = app.window(win).unwrap();
        let hdr = w.tree.first_child(dlg_modal).unwrap();
        let mut hdr_last = w.tree.first_child(hdr).unwrap();
        while let Some(n) = w.tree.next_sibling(hdr_last) {
            hdr_last = n;
        }
        let footer = w.tree.last_child(dlg_modal).unwrap();
        let c_btn = w.tree.first_child(footer).unwrap();
        let ok_btn = w.tree.next_sibling(c_btn).unwrap();
        (hdr_last, c_btn, ok_btn)
    };
    for btn in [hdr_close, cancel_btn, confirm_btn] {
        let p = center_of(&app, win, btn);
        app.click(win, p.x.value(), p.y.value());
    }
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
        Tooltip::dismiss(w, tip_tuple.0, tip_tuple.1, PopupSide::Top, &theme);
        Popover::dismiss(w, pop_tuple.0, pop_tuple.1, PopupSide::Bottom, &theme);
        Dialog::dismiss(w, dlg_scrim, Some(dlg_modal), dlg_pid, &theme);
    }
    app.step_window(win, 200.0).expect("dismissed");

    let toast_close_btn = {
        let w = app.window(win).unwrap();
        let card = w.tree.first_child(toast_host).unwrap();
        let mut last = w.tree.first_child(card).unwrap();
        while let Some(n) = w.tree.next_sibling(last) {
            last = n;
        }
        last
    };
    let tcp = center_of(&app, win, toast_close_btn);
    app.click(win, tcp.x.value(), tcp.y.value());
    let _ = md_links.borrow().len();
    assert_eq!(toast_dismissed.borrow().as_slice(), &[0]);
}
