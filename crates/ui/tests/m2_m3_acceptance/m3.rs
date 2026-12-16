use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui::{
    app::LocalLayer,
    controls::{
        button::{
            Button, ButtonTone, IconButton, IconButtonStyle, SegmentedControl, SegmentedOption,
        },
        feedback::{AlertBanner, AlertTone, ToastHost, ToastItem, ToastTone},
        forms::{FormField, Kbd, SectionCard, SettingRow},
        input::{NumberInput, SearchInput, SecretInput},
        menu::{ContextMenu, DropdownMenu, MenuEntry, MenuItem},
        navigation::ScrollArea,
        overlay::{ConfirmDialog, HoverCard, ModalPreset, ModalShell, Popover},
        pane::{FloatingCanvasToolbar, PaneFooter, PaneHeader, PaneToolbar},
        select::{Combobox, SelectOption},
        toggle::{CheckState, Checkbox, RadioCard, RadioGroup, RadioOption, Switch},
        tooltip::Tooltip,
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    finance::metric::{FeedStatus, FeedStatusPill},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

fn center_of(app: &HeadlessApp, win: ui::tree::WindowId, node: NodeId) -> LogicalPoint {
    let r = app.window(win).unwrap().node_rect(node).unwrap();
    LogicalPoint::new(
        px(r.origin.x.0 + r.size.width.0 * 0.5),
        px(r.origin.y.0 + r.size.height.0 * 0.5),
    )
}

#[test]
fn m3_portal_survival_stacked_focus_trap_anchoring_blocked_and_single_esc() {
    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "m3-portal-trap",
            LogicalSize::new(px(900.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let bg_clicks = Rc::new(Cell::new(0usize));
    let bg_clicks_ref = Rc::clone(&bg_clicks);
    let dismissed = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let d1 = Rc::clone(&dismissed);
    let d2 = Rc::clone(&dismissed);

    let (bg_btn, outer_anchor, edge_anchor, portal_root) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let portal = w.portal_root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let pane = ctx.mount_box(
            root,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let bg = Button::new("Background").mount_with(&mut ctx, pane, move || {
            bg_clicks_ref.set(bg_clicks_ref.get() + 1)
        });
        let outer_a = Button::new("OuterAnchor").mount(&mut ctx, root);
        let edge_a = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(820.0), px(600.0))
                .size(px(60.0), px(28.0)),
            VisualStyle::default().with_background(theme.palette.control),
        );
        let _ = pane;
        (bg, outer_a.root(), edge_a, portal)
    };
    app.step_window(win, 16.0).unwrap();

    let (pop1, inside1) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let inner_node = Rc::new(Cell::new(None::<NodeId>));
        let inn = Rc::clone(&inner_node);
        let pop = Popover::new()
            .width(px(220.0))
            .animate_enter(false)
            .open_anchored(
                &mut ctx,
                outer_anchor,
                move |c, panel| {
                    let b = Button::new("Inside1").mount(c, panel);
                    c.window.focus_node(b.root(), true);
                    inn.set(Some(b.root()));
                },
                Some(Box::new(move |_, _| d1.borrow_mut().push("pop1"))),
            );
        (pop, inner_node.get().unwrap())
    };
    app.step_window(win, 16.0).unwrap();

    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 1);
    assert!(app.window(win).unwrap().is_alive(pop1.panel()));
    assert_eq!(
        app.window(win)
            .unwrap()
            .visual_style(pop1.panel())
            .unwrap()
            .border
            .width,
        px(0.0)
    );
    assert!(!app.window_mut(win).unwrap().focus_node(bg_btn.root(), true));

    let pop2_btn = Rc::new(Cell::new(None::<NodeId>));
    let p2_btn_ref = Rc::clone(&pop2_btn);
    let pop2 = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        Popover::new()
            .side(PopupSide::Bottom)
            .width(px(200.0))
            .animate_enter(false)
            .open_anchored(
                &mut ctx,
                edge_anchor,
                move |c, panel| {
                    let b = Button::new("Inside2").mount(c, panel);
                    c.window.focus_node(b.root(), true);
                    p2_btn_ref.set(Some(b.root()));
                },
                Some(Box::new(move |_, _| d2.borrow_mut().push("pop2"))),
            )
    };
    app.step_window(win, 16.0).unwrap();
    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 2);
    assert_eq!(app.window(win).unwrap().focused_node(), pop2_btn.get());
    assert!(!app.window_mut(win).unwrap().focus_node(inside1, true));

    let p2_rect = app.window(win).unwrap().node_rect(pop2.panel()).unwrap();
    assert!(p2_rect.origin.x.0 >= 0.0 && p2_rect.origin.x.0 + p2_rect.size.width.0 <= 900.0);
    assert!(p2_rect.origin.y.0 >= 0.0 && p2_rect.origin.y.0 + p2_rect.size.height.0 <= 640.0);

    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 160.0).unwrap();
    assert_eq!(dismissed.borrow().as_slice(), &["pop2"]);
    assert!(app.window(win).unwrap().is_alive(pop1.panel()));
    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 1);
    assert_eq!(app.window(win).unwrap().focused_node(), Some(inside1));

    let bg_pt = center_of(&app, win, bg_btn.root());
    app.click(win, bg_pt.x.0, bg_pt.y.0);
    app.step_window(win, 160.0).unwrap();
    assert_eq!(bg_clicks.get(), 0);
    assert_eq!(dismissed.borrow().as_slice(), &["pop2", "pop1"]);
    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 0);

    let unowned_modal = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ModalShell::new("PortalSurvival")
            .animate_enter(false)
            .mount(&mut ctx, None)
    };
    app.step_window(win, 16.0).unwrap();
    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 1);

    {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        w.clear_children(root);
    }
    assert!(app.window(win).unwrap().is_alive(portal_root));
    assert!(app.window(win).unwrap().is_alive(unowned_modal.panel()));
    assert_eq!(
        app.window(win)
            .unwrap()
            .visual_style(unowned_modal.panel())
            .unwrap()
            .border
            .width,
        px(0.0)
    );

    {
        let w = app.window_mut(win).unwrap();
        w.remove_node(portal_root);
    }
    assert!(app.window(win).unwrap().is_alive(portal_root));
    assert!(!app.window(win).unwrap().is_alive(unowned_modal.panel()));

    let vp = LogicalSize::new(px(400.0), px(300.0));
    let near_bot = PopupPlacement {
        anchor: LogicalRect::new(px(360.0), px(270.0), px(32.0), px(24.0)),
        side: PopupSide::Bottom,
        align: PopupAlign::Start,
        offset: 4.0,
        margin: 8.0,
    };
    let org = near_bot.compute_origin(LogicalSize::new(px(120.0), px(80.0)), vp);
    assert!(org.y.0 + 80.0 <= 270.0);
    assert!(org.x.0 + 120.0 <= 400.0);
    assert!(org.y.0 >= 8.0);
}

#[test]
fn m3_seven_overlay_suite_arrow_vs_enter_hover_card_and_modal() {
    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "m3-overlays",
            LogicalSize::new(px(960.0), px(700.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let menu_picks = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let ctx_picks = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let combo_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let modal_dismissed = Rc::new(Cell::new(false));
    let confirm_hits = Rc::new(Cell::new(0usize));

    let mp = Rc::clone(&menu_picks);
    let cp = Rc::clone(&ctx_picks);
    let kbp = Rc::clone(&combo_picks);
    let md = Rc::clone(&modal_dismissed);
    let ch = Rc::clone(&confirm_hits);

    let (menu_anchor, ctx_zone, hover_trigger, tip_node, mut combo_h) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .gap(px(0.0), px(12.0))
                .padding(LogicalEdges::all(px(16.0))),
            VisualStyle::default(),
        );
        let m_btn = Button::new("Menu").mount(&mut ctx, col);
        let cz = ctx.mount_box(
            col,
            LayoutStyle::default().size(px(180.0), px(40.0)),
            VisualStyle::default().with_background(theme.palette.section_card),
        );
        ContextMenu::new(vec![
            MenuEntry::Item(MenuItem::new("copy", "Copy").shortcut("Ctrl+C")),
            MenuEntry::Divider,
            MenuEntry::Item(MenuItem::new("del", "Delete").danger(true)),
        ])
        .attach(&mut ctx, cz, move |id| cp.borrow_mut().push(id));

        let ht = Button::new("HoverCardTarget").mount(&mut ctx, col);
        HoverCard::new()
            .width(px(200.0))
            .animate_enter(false)
            .attach(&mut ctx, ht.root(), |c, panel| {
                Button::new("CardAction").mount(c, panel);
            });

        let tip = Button::new("TooltipTarget").mount(&mut ctx, col);
        Tooltip::plain("Helpful tooltip").attach(&mut ctx, tip.root());

        let combo = Combobox::new(
            vec![
                SelectOption::new("btc", "Bitcoin").meta("Spot"),
                SelectOption::new("eth", "Ethereum").meta("Perp"),
                SelectOption::new("sol", "Solana").meta("Spot"),
            ],
            Some(0),
        )
        .animate_enter(false)
        .mount_with(&mut ctx, col, move |i| kbp.borrow_mut().push(i));

        (m_btn.root(), cz, ht.root(), tip.root(), combo)
    };
    app.step_window(win, 16.0).unwrap();

    let mh = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        DropdownMenu::new(vec![
            MenuEntry::Item(MenuItem::new("a", "Alpha").checked(true)),
            MenuEntry::Item(MenuItem::new("b", "Beta").icon(IconName::Settings)),
            MenuEntry::Item(MenuItem::new("disabled", "Disabled").disabled(true)),
        ])
        .open(&mut ctx, menu_anchor, move |id| mp.borrow_mut().push(id))
    };
    app.step_window(win, 16.0).unwrap();
    assert!(app.window(win).unwrap().is_alive(mh.panel()));
    assert_eq!(
        app.window(win)
            .unwrap()
            .visual_style(mh.panel())
            .unwrap()
            .border
            .width,
        px(0.0)
    );
    assert_eq!(app.focused_node(win), Some(mh.panel()));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(menu_picks.borrow().is_empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    assert!(app.window(win).unwrap().has_open_popups());
    assert!(menu_picks.borrow().is_empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 160.0).unwrap();
    assert_eq!(menu_picks.borrow().as_slice(), &[SmolStr::new_static("b")]);
    assert!(!app.window(win).unwrap().has_open_popups());

    let cz_pt = center_of(&app, win, ctx_zone);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: cz_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: cz_pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    assert!(app.window(win).unwrap().has_open_popups());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(ctx_picks.borrow().is_empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 160.0).unwrap();
    assert_eq!(ctx_picks.borrow().as_slice(), &[SmolStr::new_static("del")]);

    let ht_pt = center_of(&app, win, hover_trigger);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: ht_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    {
        let w = app.window(win).unwrap();
        let hc_root = *w.children(w.portal_root()).last().expect("hover card");
        assert_eq!(w.visual_style(hc_root).unwrap().border.width, px(0.0));
    }
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(0.0), px(0.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 160.0).unwrap();
    let tip_pt = center_of(&app, win, tip_node);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: tip_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 600.0).unwrap();
    {
        let w = app.window(win).unwrap();
        let (_, tip_root) = w.active_tooltip().expect("active tooltip");
        assert_eq!(w.visual_style(tip_root).unwrap().border.width, px(0.0));
    }

    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.open(w, false));
        assert!(combo_h.is_open());
    }
    app.step_window(win, 16.0).unwrap();
    for ch_s in ["e", "t", "h"] {
        app.inject_input(
            win,
            InputKind::Key {
                code: KeyCode::KeyE,
                state: ui::event::KeyState::Down,
                modifiers: Modifiers::empty(),
                repeat: false,
                text: Some(SmolStr::new(ch_s)),
            },
        );
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 160.0).unwrap();
    assert_eq!(combo_picks.borrow().as_slice(), &[1]);
    assert_eq!(combo_h.selected(), Some(1));
    {
        let w = app.window_mut(win).unwrap();
        assert!(combo_h.set_selected(w, Some(2), &theme));
        combo_h.set_options(w, vec![SelectOption::new("xrp", "Ripple")], Some(0), &theme);
        assert!(combo_h.set_disabled(w, true, &theme));
        assert!(!combo_h.open(w, false));
    }

    let modal_h = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ModalShell::new("Edit API Key")
            .subtitle("Scoped permissions")
            .preset(ModalPreset::Form)
            .show_footer(true)
            .animate_enter(false)
            .mount(&mut ctx, Some(Box::new(move |_, _| md.set(true))))
    };
    app.step_window(win, 16.0).unwrap();
    assert!(modal_h.footer().is_some());
    assert!(app.window(win).unwrap().is_alive(modal_h.body()));
    assert_eq!(
        app.window(win)
            .unwrap()
            .visual_style(modal_h.panel())
            .unwrap()
            .border
            .width,
        px(0.0)
    );
    {
        let w = app.window_mut(win).unwrap();
        assert!(modal_h.dismiss(w));
    }
    app.step_window(win, 160.0).unwrap();
    assert!(modal_dismissed.get());

    let confirm_h = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        ConfirmDialog::new("Delete Order")
            .description("Irreversible action")
            .confirm_label("Delete", ButtonTone::Danger)
            .cancel_label("Keep")
            .animate_enter(false)
            .mount_with(&mut ctx, move || ch.set(ch.get() + 1), || {}, None)
    };
    app.step_window(win, 16.0).unwrap();
    assert_eq!(
        app.window(win)
            .unwrap()
            .visual_style(confirm_h.panel())
            .unwrap()
            .border
            .width,
        px(0.0)
    );
    let ok_btn = {
        let w = app.window(win).unwrap();
        let footer = confirm_h.footer().unwrap();
        let cancel_btn = w.first_child(footer).unwrap();
        w.next_sibling(cancel_btn).unwrap()
    };
    let ok_pt = center_of(&app, win, ok_btn);
    app.click(win, ok_pt.x.0, ok_pt.y.0);
    app.step_window(win, 160.0).unwrap();
    assert_eq!(confirm_hits.get(), 1);
}

#[test]
fn m3_controls_handles_scrollbars_toast_forms_and_pane_chrome() {
    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "m3-controls",
            LogicalSize::new(px(1000.0), px(1200.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let scroll_events = Rc::new(Cell::new(0usize));
    let se_ref = Rc::clone(&scroll_events);
    let radio_picks = Rc::new(RefCell::new(Vec::<usize>::new()));
    let rp = Rc::clone(&radio_picks);

    let (
        mut search_h,
        mut secret_h,
        mut num_h,
        mut seg_h,
        mut radio_h,
        mut sw_h,
        mut cb_h,
        mut toast_h,
        mut banner_h,
        mut field_h,
        mut btn_h,
        mut icon_btn_h,
        scroll_vp,
        sa_h,
        hud_bar,
    ) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root_col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .fill()
                .gap(px(0.0), px(8.0))
                .padding(LogicalEdges::all(px(12.0))),
            VisualStyle::default(),
        );

        let (hdr_root, _, hdr_right) = PaneHeader::new()
            .title("Execution")
            .icon(IconName::Activity)
            .mount(&mut ctx, root_col);
        ctx.set_local_layer(hdr_root, LocalLayer::Raised);
        let tb_h = IconButton::new(IconName::Settings, "Settings")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount(&mut ctx, hdr_right);
        let (_, tb_row) = PaneToolbar::new().mount(&mut ctx, root_col);
        let btn = Button::new("Execute")
            .tone(ButtonTone::Primary)
            .mount(&mut ctx, tb_row);
        let (_, _, ftr_right) = PaneFooter::new().mount(&mut ctx, root_col);
        let _pill = FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 14,
            hz: 60,
        })
        .mount(&mut ctx, ftr_right);
        let _ = FeedStatusPill::new(FeedStatus::Reconnecting { attempt: 1, max: 5 })
            .mount(&mut ctx, ftr_right);
        let _ = FeedStatusPill::new(FeedStatus::Stale).mount(&mut ctx, ftr_right);
        let _ = FeedStatusPill::new(FeedStatus::Disconnected).mount(&mut ctx, ftr_right);
        let hud = FloatingCanvasToolbar::new().mount(&mut ctx, root_col);
        Kbd::new("Ctrl+K").mount(&mut ctx, hud);

        let card = SectionCard::new()
            .title("Preferences")
            .description("Account & trading defaults")
            .mount(&mut ctx, root_col);
        let (_, sw) = SettingRow::new("Auto Confirm")
            .description("Skip second modal")
            .control_width(px(48.0))
            .mount_with(&mut ctx, card, |c, slot| {
                Switch::new(false).mount_with(c, slot, || {})
            });
        let cb =
            Checkbox::new("Post Only", CheckState::Unchecked).mount_with(&mut ctx, card, || {});

        let (field, srch) = FormField::new("API Filter")
            .required(true)
            .helper("Filter endpoints")
            .mount_with(&mut ctx, card, |c, slot| {
                SearchInput::new("").placeholder("Search...").mount(c, slot)
            });
        let sec = SecretInput::new("secret-token").mount(&mut ctx, card);
        let num = NumberInput::new(10.0)
            .min(0.0)
            .max(100.0)
            .step(5.0)
            .precision(1)
            .unit("USD")
            .mount(&mut ctx, card);
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("s", "Spot"),
                SegmentedOption::new("p", "Perp"),
            ],
            0,
        )
        .mount(&mut ctx, card);
        let rg = RadioGroup::new(
            vec![
                RadioOption::new("r1", "Maker").description("0 bps"),
                RadioOption::new("r2", "Taker").description("4 bps"),
            ],
            Some(0),
        )
        .card_style(true)
        .mount_with(&mut ctx, card, move |i| rp.borrow_mut().push(i));
        let _rc = RadioCard::new("Solo Card")
            .description("Standalone")
            .selected(true)
            .mount(&mut ctx, card);
        let banner = AlertBanner::new("Synced", AlertTone::Info)
            .detail("All channels healthy")
            .mount(&mut ctx, card);

        let sa_h = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(300.0), px(80.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root_col);
        let vp = sa_h.viewport();
        for i in 0..10 {
            ctx.mount_text(
                vp,
                format!("Item {i}"),
                TextRole::Body,
                theme.palette.text_primary,
                LayoutStyle::default().height(px(24.0)),
            );
        }
        ctx.window.on_scroll_change(vp, move |_, _| {
            se_ref.set(se_ref.get() + 1);
        });

        let th = ToastHost::mount(&mut ctx);
        (
            srch, sec, num, seg, rg, sw, cb, th, banner, field, btn, tb_h, vp, sa_h, hud,
        )
    };
    app.step_window(win, 16.0).unwrap();

    assert!(app.window(win).unwrap().is_alive(hud_bar));
    assert_eq!(
        app.window(win)
            .unwrap()
            .visual_style(hud_bar)
            .unwrap()
            .border
            .width,
        px(0.0)
    );

    let thumb_node = sa_h.vertical_scrollbar().unwrap().thumb();
    let vp_pt = center_of(&app, win, scroll_vp);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: vp_pt,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(40.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    assert!(scroll_events.get() >= 1);
    let thumb_rect = app
        .window(win)
        .unwrap()
        .node_motion(thumb_node)
        .rect_override()
        .unwrap();
    assert_eq!(thumb_rect[2], 3.0);

    {
        let w = app.window_mut(win).unwrap();
        assert!(search_h.set_value(w, "BTC", false));
        assert_eq!(search_h.value(w), "BTC");
    }
    app.step_window(win, 16.0).unwrap();
    let clr_pt = center_of(&app, win, search_h.clear_button());
    assert_eq!(
        app.window(win).unwrap().hit_test(clr_pt),
        Some(search_h.clear_button()),
        "clear_button rect={:?}",
        app.window(win).unwrap().node_rect(search_h.clear_button())
    );
    app.click(win, clr_pt.x.0, clr_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    assert_eq!(search_h.value(app.window(win).unwrap()), "");

    let prev_focus = Some(search_h.text_node());
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(search_h.text_node(), false);
        assert_eq!(w.focused_node(), prev_focus);
        let t1 = toast_h.push(w, ToastItem::new(ToastTone::Info, "T1"), &theme);
        let _t2 = toast_h.push(w, ToastItem::new(ToastTone::Success, "T2"), &theme);
        let _t3 = toast_h.push(w, ToastItem::new(ToastTone::Warning, "T3"), &theme);
        let _t4 = toast_h.push(
            w,
            ToastItem::new(ToastTone::Danger, "T4").detail("Overflow"),
            &theme,
        );
        assert_eq!(toast_h.len(), 3);
        assert_eq!(w.focused_node(), prev_focus);
        assert!(!toast_h.dismiss(w, t1, &theme));
        let wrapper = w.parent(toast_h.root()).expect("toast wrapper");
        let wrap_r = w.node_screen_rect(wrapper);
        assert!((wrap_r.origin.y.0 - 48.0).abs() <= 0.5);
        let first_toast = w.first_child(toast_h.root()).expect("toast card");
        assert_eq!(w.visual_style(first_toast).unwrap().border.width, px(0.0));
    }

    let eye_pt = center_of(&app, win, secret_h.toggle_button());
    assert!(secret_h.is_masked());
    app.click(win, eye_pt.x.0, eye_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    assert!(!secret_h.is_masked());
    {
        let w = app.window_mut(win).unwrap();
        secret_h.set_masked(w, true, &theme);
        secret_h.set_invalid(w, true, &theme);
        secret_h.set_loading(w, true, &theme);
        secret_h.set_disabled(w, true, &theme);
    }

    {
        let w = app.window_mut(win).unwrap();
        num_h.focus(w);
    }
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.step_window(win, 16.0).unwrap();
    assert_eq!(num_h.numeric_value(app.window(win).unwrap()), Some(15.0));

    let btn_pt = center_of(&app, win, btn_h.root());
    app.click(win, btn_pt.x.0, btn_pt.y.0);
    app.step_window(win, 16.0).unwrap();
    assert!(!app.window(win).unwrap().focus_visible());
    {
        let w = app.window_mut(win).unwrap();
        w.set_focus_policy(btn_h.root(), FocusPolicy::TabStop);
        w.focus_node(btn_h.root(), true);
        assert!(w.focus_visible());
    }

    {
        let w = app.window_mut(win).unwrap();
        num_h.set_numeric_value(w, 25.0, false);
        assert_eq!(num_h.numeric_value(w), Some(25.0));
        assert!(num_h.set_invalid(w, true, &theme));
        assert!(num_h.set_loading(w, true, &theme));
        assert!(num_h.set_disabled(w, true, &theme));
        assert!(seg_h.set_selected(w, 1, &theme));
        assert!(seg_h.set_disabled(w, true, &theme));
        assert!(radio_h.set_selected(w, Some(1), &theme));
        assert!(radio_h.set_disabled(w, true, &theme));
        assert!(sw_h.set_checked(w, true, &theme));
        assert!(sw_h.set_disabled(w, true, &theme));
        assert!(cb_h.set_state(w, CheckState::Indeterminate, &theme));
        assert!(cb_h.set_disabled(w, true, &theme));
        banner_h.set_content(w, AlertTone::Warning, "Degraded", None, &theme);
        field_h.set_error(w, Some(SmolStr::new_static("Invalid query")), &theme);
        assert_eq!(field_h.error(), Some("Invalid query"));
        field_h.set_error(w, None, &theme);
        btn_h.set_label(w, "Saved");
        btn_h.set_disabled(w, true, &theme);
        icon_btn_h.set_icon(w, IconName::Check, &theme);
        icon_btn_h.set_disabled(w, true, &theme);
    }
}
