use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui::{
    controls::{
        button::{Button, IconButton, SegmentedControl, SegmentedOption},
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, RatioBar, ToastHost, ToastItem,
            ToastTone,
        },
        forms::SectionCard,
        input::{NumberInput, SearchInput, SecretInput, TextInput},
        menu::{ContextMenu, DropdownMenu, MenuEntry, MenuItem},
        navigation::ScrollArea,
        overlay::{HoverCard, ModalPreset, ModalShell, Popover},
        pane::PaneHeader,
        select::{Combobox, Select, SelectOption},
        tabs::{
            TabBar, TabItem, underline_tab_container_layout, underline_tab_indicator_layout,
            underline_tab_indicator_visual, underline_tab_item_layout, underline_tab_state_style,
            underline_tab_visual,
        },
        toggle::{CheckState, Checkbox, RadioGroup, RadioOption, Switch},
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{CanvasRoot, GlassPanel},
    },
    math::{
        CornerRadii, LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, ScaleFactor,
        px,
    },
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, MarketColorScheme, RadiusTokens, SurfaceRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};

fn make_app(w: f32, h: f32, reduce_motion: bool) -> (HeadlessApp, ui::tree::WindowId, Arc<Theme>) {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "r1-r9-acceptance",
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::ONE,
        )
        .expect("create window");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion,
    });
    if reduce_motion {
        app.window_mut(win).expect("win").set_reduce_motion(true);
    }
    (app, win, theme)
}

fn center_pt(app: &HeadlessApp, win: ui::tree::WindowId, node: NodeId) -> (f32, f32) {
    let r = app.window(win).expect("win").node_screen_rect(node);
    (
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    )
}

fn capsule_rect(w: &ui::app::Window, capsule: NodeId) -> LogicalRect {
    let [x, y, width, height] = w
        .node_motion(capsule)
        .rect_override()
        .expect("capsule rect_override");
    LogicalRect::new(px(x), px(y), px(width), px(height))
}

#[test]
fn r1_unified_radius_scale_and_compact_container_paddings() {
    assert_eq!(
        std::mem::size_of::<RadiusTokens>(),
        std::mem::size_of::<[LogicalPx; 3]>()
    );
    let (mut app, win, theme) = make_app(960.0, 900.0, true);
    assert_eq!(theme.radius.none, px(0.0));
    assert_eq!(theme.radius.base, px(4.0));
    assert_eq!(theme.radius.pill, px(999.0));
    assert_eq!(theme.tooltip_style().corner_radius, px(4.0));

    let base_r = CornerRadii::all(theme.radius.base);
    let pill_r = CornerRadii::all(theme.radius.pill);

    for role in [
        SurfaceRole::GlassPanel,
        SurfaceRole::SectionCard,
        SurfaceRole::InputWell,
        SurfaceRole::Control,
        SurfaceRole::FlatRow,
    ] {
        assert_eq!(theme.surface_visual(role).corner_radius, base_r);
    }

    let (
        glass_node,
        card_node,
        card_child0,
        card_child1,
        btn_node,
        icon_btn_node,
        seg_track,
        seg_capsule,
        sel_trigger,
        chk_xs,
        chk_sm,
        chk_md,
        sw_track,
        sw_thumb,
        rg_root,
        badge_root,
        badge_dot,
        banner_root,
        prog_root,
        ratio_root,
        scroll_outer,
        mut toast_host,
        pop_anchor,
        hc_anchor,
        dd_anchor,
    ) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let glass = GlassPanel::new()
            .layout(LayoutStyle::default().size(px(120.0), px(32.0)))
            .mount(&mut ctx, root);
        let card = SectionCard::new().mount(&mut ctx, root);
        let c0 = ctx.mount_box(
            card,
            LayoutStyle::default().size(px(40.0), px(12.0)),
            VisualStyle::default(),
        );
        let c1 = ctx.mount_box(
            card,
            LayoutStyle::default().size(px(40.0), px(12.0)),
            VisualStyle::default(),
        );
        let btn = Button::new("Ok").mount(&mut ctx, root).root();
        let ib = IconButton::new(IconName::Settings, "Settings")
            .mount(&mut ctx, root)
            .root();
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let seg_cap = ctx.window.first_child(seg.root()).expect("capsule");
        let sel = Select::new(vec![SelectOption::new("1", "One")], Some(0))
            .mount(&mut ctx, root)
            .root();
        let c_xs = Checkbox::new("Xs", CheckState::Checked)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, || {})
            .box_node();
        let c_sm = Checkbox::new("Sm", CheckState::Checked)
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, root, || {})
            .box_node();
        let c_md = Checkbox::new("Md", CheckState::Checked)
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, || {})
            .box_node();
        let sw = Switch::new(true).mount_with(&mut ctx, root, || {});
        let rg = RadioGroup::new(vec![RadioOption::new("r", "R")], Some(0)).mount(&mut ctx, root);
        let bdg = Badge::new("LIVE")
            .tone(BadgeTone::Success)
            .live_dot(true)
            .mount(&mut ctx, root);
        let bdg_dot = ctx.window.first_child(bdg.root()).expect("dot");
        let ban = AlertBanner::new("Notice", AlertTone::Info)
            .mount(&mut ctx, root)
            .root();
        let prg = ProgressBar::new(0.5).mount(&mut ctx, root).root();
        let rat = RatioBar::new(0.5).mount(&mut ctx, root).root();
        let sa_h = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(140.0), px(60.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let (sa_out, sa_vp) = (sa_h.outer(), sa_h.viewport());
        for _ in 0..8 {
            ctx.mount_box(
                sa_vp,
                LayoutStyle::default().size(px(120.0), px(20.0)),
                VisualStyle::default(),
            );
        }
        let mut th = ToastHost::mount(&mut ctx);
        th.push(ctx.window, ToastItem::new(ToastTone::Info, "Saved"), &theme);
        let pop_a = Button::new("Pop").mount(&mut ctx, root).root();
        let hc_a = Button::new("HC").mount(&mut ctx, root).root();
        let dd_a = Button::new("DD").mount(&mut ctx, root).root();
        (
            glass,
            card,
            c0,
            c1,
            btn,
            ib,
            seg.root(),
            seg_cap,
            sel,
            c_xs,
            c_sm,
            c_md,
            sw.track(),
            sw.thumb(),
            rg.root(),
            bdg.root(),
            bdg_dot,
            ban,
            prg,
            rat,
            sa_out,
            th,
            pop_a,
            hc_a,
            dd_a,
        )
    };

    app.step_window(win, 16.0).expect("layout");

    {
        let w = app.window(win).expect("win");
        for rect_node in [
            glass_node,
            card_node,
            btn_node,
            icon_btn_node,
            seg_track,
            seg_capsule,
            sel_trigger,
            chk_xs,
            chk_sm,
            chk_md,
            badge_root,
            banner_root,
            prog_root,
            ratio_root,
        ] {
            assert_eq!(
                w.visual_style(rect_node).expect("vis").corner_radius,
                base_r
            );
        }

        assert_eq!(
            w.visual_style(glass_node).expect("glass").border.width,
            px(0.0)
        );
        assert_eq!(
            w.visual_style(card_node).expect("card").border.width,
            px(1.0)
        );

        let thumb = w.children(scroll_outer)[1];
        let rg_ring = w
            .first_child(w.first_child(rg_root).expect("radio row"))
            .expect("ring");
        let rg_dot = w.first_child(rg_ring).expect("inner dot");
        let toast_card = w.first_child(toast_host.root()).expect("toast card");
        let toast_accent = w.first_child(toast_card).expect("toast accent");

        assert_eq!(
            w.visual_style(toast_card).expect("toast").corner_radius,
            base_r
        );
        assert_eq!(
            w.visual_style(toast_card).expect("toast").border.width,
            px(0.0)
        );
        for pill_node in [
            sw_track,
            sw_thumb,
            rg_ring,
            rg_dot,
            thumb,
            badge_dot,
            toast_accent,
        ] {
            assert_eq!(
                w.visual_style(pill_node).expect("pill").corner_radius,
                pill_r
            );
        }

        let card_r = w.node_screen_rect(card_node);
        let c0_r = w.node_screen_rect(card_child0);
        let c1_r = w.node_screen_rect(card_child1);
        assert!((c0_r.origin.x.0 - card_r.origin.x.0 - 12.0).abs() <= 0.5);
        assert!((c0_r.origin.y.0 - card_r.origin.y.0 - 12.0).abs() <= 0.5);
        assert!((c1_r.origin.y.0 - (c0_r.origin.y.0 + c0_r.size.height.0) - 8.0).abs() <= 0.5);
    }

    let (pop_panel, pop_child) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let child_slot: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
        let cs = Rc::clone(&child_slot);
        let ph = Popover::new().animate_enter(false).open_anchored(
            &mut ctx,
            pop_anchor,
            move |c, p| {
                let b = c.mount_box(
                    p,
                    LayoutStyle::default().size(px(40.0), px(16.0)),
                    VisualStyle::default(),
                );
                cs.set(Some(b));
            },
            None,
        );
        (ph.panel(), child_slot.get().expect("pop child"))
    };
    app.step_window(win, 16.0).expect("pop step");
    {
        let w = app.window(win).expect("win");
        assert_eq!(
            w.visual_style(pop_panel).expect("vis").corner_radius,
            base_r
        );
        assert_eq!(
            w.visual_style(pop_panel).expect("vis").border.width,
            px(0.0)
        );
        let pr = w.node_screen_rect(pop_panel);
        let cr = w.node_screen_rect(pop_child);
        assert!((cr.origin.x.0 - pr.origin.x.0 - 8.0).abs() <= 0.5);
        assert!((cr.origin.y.0 - pr.origin.y.0 - 8.0).abs() <= 0.5);
    }
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close pop");

    let (hc_panel, hc_child) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let child_slot: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
        let cs = Rc::clone(&child_slot);
        let hc = HoverCard::new().animate_enter(false).open_anchored(
            &mut ctx,
            hc_anchor,
            move |c, p| {
                let b = c.mount_box(
                    p,
                    LayoutStyle::default().size(px(40.0), px(16.0)),
                    VisualStyle::default(),
                );
                cs.set(Some(b));
            },
        );
        (hc.root(), child_slot.get().expect("hc child"))
    };
    app.step_window(win, 16.0).expect("hc step");
    {
        let w = app.window(win).expect("win");
        assert_eq!(w.visual_style(hc_panel).expect("vis").corner_radius, base_r);
        assert_eq!(w.visual_style(hc_panel).expect("vis").border.width, px(0.0));
        let hr = w.node_screen_rect(hc_panel);
        let cr = w.node_screen_rect(hc_child);
        assert!((cr.origin.x.0 - hr.origin.x.0 - 8.0).abs() <= 0.5);
        assert!((cr.origin.y.0 - hr.origin.y.0 - 8.0).abs() <= 0.5);
    }
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close hc");

    let dd_panel = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        DropdownMenu::new(vec![MenuEntry::Item(MenuItem::new("m0", "Item 0"))])
            .open(&mut ctx, dd_anchor, |_| {})
            .panel()
    };
    app.step_window(win, 16.0).expect("dd step");
    {
        let w = app.window(win).expect("win");
        assert_eq!(w.visual_style(dd_panel).expect("vis").corner_radius, base_r);
        assert_eq!(w.visual_style(dd_panel).expect("vis").border.width, px(0.0));
        let mr = w.node_screen_rect(dd_panel);
        let row0 = w.first_child(dd_panel).expect("row0");
        let rr = w.node_screen_rect(row0);
        assert!((rr.origin.x.0 - mr.origin.x.0 - 4.0).abs() <= 0.5);
        assert!((rr.origin.y.0 - mr.origin.y.0 - 4.0).abs() <= 0.5);
    }
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close dd");

    let (modal, body_child, footer_child) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let m = ModalShell::new("Compact Modal")
            .preset(ModalPreset::Confirm)
            .show_footer(true)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let bc = ctx.mount_box(
            m.body(),
            LayoutStyle::default().size(px(80.0), px(20.0)),
            VisualStyle::default(),
        );
        let fc = ctx.mount_box(
            m.footer().expect("footer"),
            LayoutStyle::default().size(px(60.0), px(24.0)),
            VisualStyle::default(),
        );
        (m, bc, fc)
    };
    app.step_window(win, 16.0).expect("modal step");
    {
        let w = app.window(win).expect("win");
        assert_eq!(
            w.visual_style(modal.panel()).expect("vis").corner_radius,
            base_r
        );
        assert_eq!(
            w.visual_style(modal.panel()).expect("vis").border.width,
            px(0.0)
        );
        let br = w.node_screen_rect(modal.body());
        let bcr = w.node_screen_rect(body_child);
        assert!((bcr.origin.x.0 - br.origin.x.0 - 12.0).abs() <= 0.5);
        assert!((bcr.origin.y.0 - br.origin.y.0 - 12.0).abs() <= 0.5);

        let ftr = modal.footer().expect("footer");
        let fr = w.node_screen_rect(ftr);
        let fcr = w.node_screen_rect(footer_child);
        assert!(
            (fr.origin.x.0 + fr.size.width.0 - (fcr.origin.x.0 + fcr.size.width.0) - 12.0).abs()
                <= 0.5
        );

        let hdr = w.first_child(modal.panel()).expect("header");
        let hr = w.node_screen_rect(hdr);
        let hdr_title = w.first_child(hdr).expect("title");
        let tr = w.node_screen_rect(hdr_title);
        assert!((tr.origin.x.0 - hr.origin.x.0 - 12.0).abs() <= 0.5);
    }

    toast_host.clear(app.window_mut(win).expect("win"), &theme);
}

#[test]
fn r2_segmented_control_exact_heights_sliding_capsule_and_reduce_motion() {
    let (mut app, win, theme) = make_app(700.0, 400.0, false);
    let picks: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));

    let (xs_seg, sm_seg, md_seg, icon_xs, custom_sm, flex_seg) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let pk = Rc::clone(&picks);
        let mut xs = SegmentedControl::new(
            vec![
                SegmentedOption::new("s", "S"),
                SegmentedOption::new("l", "LongerLabel"),
                SegmentedOption::new("m", "Mid"),
            ],
            1,
        )
        .size(ControlSize::Xs)
        .mount_with(&mut ctx, root, move |i| pk.borrow_mut().push(i));
        assert!(xs.set_selected(ctx.window, 0, &theme));
        let sm = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "Alpha"),
                SegmentedOption::new("b", "Beta"),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount(&mut ctx, root);
        let md = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "One"),
                SegmentedOption::new("b", "Two"),
            ],
            0,
        )
        .size(ControlSize::Md)
        .mount(&mut ctx, root);
        let ix = SegmentedControl::new(
            vec![
                SegmentedOption::icon("g", IconName::Grid, "Grid"),
                SegmentedOption::icon("l", IconName::Layers, "Layers"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount(&mut ctx, root);
        let (cs, _) = SegmentedControl::new(
            vec![
                SegmentedOption::new("c0", "C0"),
                SegmentedOption::new("c1", "C1"),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount_custom(&mut ctx, root, |c, btn, _, _| {
            c.mount_box(
                btn,
                LayoutStyle::default().size(px(8.0), px(8.0)),
                VisualStyle::default(),
            )
        });
        let flex = SegmentedControl::new(
            vec![
                SegmentedOption::new("f0", "Left"),
                SegmentedOption::new("f1", "Right"),
            ],
            1,
        )
        .size(ControlSize::Sm)
        .mount(&mut ctx, root);
        for &btn in flex.buttons() {
            let mut l = ctx.window.layout_style(btn).expect("btn lay").clone();
            l = l.flex_grow(1.0).min_width(px(0.0));
            let _ = ctx.window.set_layout_style(btn, l);
        }
        let mut track_l = ctx.window.layout_style(flex.root()).expect("track lay");
        track_l = track_l.width_percent(1.0);
        let _ = ctx.window.set_layout_style(flex.root(), track_l);

        (xs, sm, md, ix, cs, flex)
    };

    app.step_window(win, 16.0).expect("initial layout");

    {
        let w = app.window(win).expect("win");
        for (handle, outer_h, inner_h) in [
            (&xs_seg, 24.0, 20.0),
            (&sm_seg, 28.0, 24.0),
            (&md_seg, 32.0, 28.0),
        ] {
            let tr = w.node_screen_rect(handle.root());
            assert!((tr.size.height.0 - outer_h).abs() <= 0.5);
            for &btn in handle.buttons() {
                let br = w.node_screen_rect(btn);
                assert!((br.size.height.0 - inner_h).abs() <= 0.5);
            }
        }
        for &btn in icon_xs.buttons() {
            let br = w.node_screen_rect(btn);
            assert!((br.size.width.0 - 20.0).abs() <= 0.5);
            assert!((br.size.height.0 - 20.0).abs() <= 0.5);
        }
        for &btn in custom_sm.buttons() {
            let br = w.node_screen_rect(btn);
            assert!((br.size.width.0 - 24.0).abs() <= 0.5);
            assert!((br.size.height.0 - 24.0).abs() <= 0.5);
        }

        let xs_cap = w.first_child(xs_seg.root()).expect("capsule");
        assert!(w.is_pointer_transparent(xs_cap));
        assert!(w.a11y_role(xs_cap).is_none());
        assert_eq!(
            w.visual_style(xs_cap).expect("vis").background,
            theme.palette.control
        );
        assert_eq!(
            capsule_rect(w, xs_cap),
            w.node_screen_rect(xs_seg.buttons()[0])
        );
    }

    let (b1x, b1y) = center_pt(&app, win, xs_seg.buttons()[1]);
    app.click(win, b1x, b1y);
    assert_eq!(picks.borrow().as_slice(), &[1]);
    let mut xs_mut = xs_seg;
    {
        let w = app.window_mut(win).expect("win");
        assert!(xs_mut.set_selected(w, 1, &theme));
    }
    app.step_window(win, 16.0).expect("mid slide");
    let xs_cap = app
        .window(win)
        .expect("win")
        .first_child(xs_mut.root())
        .expect("cap");
    {
        let w = app.window(win).expect("win");
        let b0_r = w.node_screen_rect(xs_mut.buttons()[0]);
        let b1_r = w.node_screen_rect(xs_mut.buttons()[1]);
        let [cx, _, cw, _] = w
            .node_motion(xs_cap)
            .rect_override()
            .expect("mid-slide rect_override");
        assert!(cx > b0_r.origin.x.0 && cx < b1_r.origin.x.0);
        assert!(cw > b0_r.size.width.0 && cw < b1_r.size.width.0);
    }
    for _ in 0..20 {
        app.step_window(win, 16.0).expect("settle");
    }
    {
        let w = app.window(win).expect("win");
        assert_eq!(
            capsule_rect(w, xs_cap),
            w.node_screen_rect(xs_mut.buttons()[1])
        );
    }

    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    assert_eq!(picks.borrow().as_slice(), &[1, 2]);
    {
        let w = app.window_mut(win).expect("win");
        assert!(xs_mut.set_selected(w, 2, &theme));
    }
    for _ in 0..20 {
        app.step_window(win, 16.0).expect("settle arrow");
    }
    {
        let w = app.window(win).expect("win");
        assert_eq!(
            capsule_rect(w, xs_cap),
            w.node_screen_rect(xs_mut.buttons()[2])
        );
    }

    app.resize_window(
        win,
        LogicalSize::new(px(920.0), px(400.0)),
        ScaleFactor::ONE,
    );
    app.step_window(win, 16.0).expect("resize");
    {
        let w = app.window(win).expect("win");
        let flex_cap = w.first_child(flex_seg.root()).expect("flex cap");
        assert_eq!(
            capsule_rect(w, flex_cap),
            w.node_screen_rect(flex_seg.buttons()[1])
        );
    }

    {
        let w = app.window_mut(win).expect("win");
        let dead_btn = xs_mut.buttons()[0];
        w.remove_node(dead_btn);
        assert!(xs_mut.set_selected(w, 0, &theme));
    }

    let (mut rm_app, rm_win, rm_theme) = make_app(500.0, 200.0, true);
    let mut rm_seg = {
        let w = rm_app.window_mut(rm_win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&rm_theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "Short"),
                SegmentedOption::new("b", "MuchLongerOption"),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount(&mut ctx, root)
    };
    rm_app.step_window(rm_win, 16.0).expect("rm init");
    {
        let w = rm_app.window_mut(rm_win).expect("win");
        assert!(rm_seg.set_selected(w, 1, &rm_theme));
    }
    rm_app.step_window(rm_win, 16.0).expect("rm instant");
    {
        let w = rm_app.window(rm_win).expect("win");
        let rm_cap = w.first_child(rm_seg.root()).expect("rm cap");
        let m = w.node_motion(rm_cap);
        assert_eq!(m.translate.x, 0.0);
        assert_eq!(m.scale.x, 1.0);
        assert_eq!(
            capsule_rect(w, rm_cap),
            w.node_screen_rect(rm_seg.buttons()[1])
        );
    }
}

fn find_scroll_area_and_thumb(w: &ui::app::Window, panel: NodeId) -> (NodeId, NodeId, NodeId) {
    fn visit(w: &ui::app::Window, node: NodeId) -> Option<(NodeId, NodeId, NodeId)> {
        let kids = w.children(node);
        if kids.len() == 3 && w.a11y_role(kids[0]) == Some(accesskit::Role::ScrollView) {
            return Some((node, kids[0], kids[1]));
        }
        for k in kids {
            if let Some(found) = visit(w, k) {
                return Some(found);
            }
        }
        None
    }
    visit(w, panel).expect("scroll area inside popup")
}

#[test]
fn r3_select_and_combobox_always_visible_scrollbar_and_meta_clearance() {
    let (mut app, win, theme) = make_app(640.0, 480.0, true);
    let long_opts: Vec<SelectOption> = (0..20)
        .map(|i| SelectOption::new(format!("id_{i}"), format!("Instrument {i:02}")).meta("PERP"))
        .collect();
    let short_opts: Vec<SelectOption> = (0..3)
        .map(|i| SelectOption::new(format!("s_{i}"), format!("Short {i}")).meta("SPOT"))
        .collect();

    let (mut sel_long, mut sel_short, mut combo_long) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let sl = Select::new(long_opts.clone(), Some(0))
            .width(px(200.0))
            .max_popup_height(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let ss = Select::new(short_opts, Some(0))
            .width(px(200.0))
            .max_popup_height(px(200.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let cl = Combobox::new(long_opts, Some(0))
            .width(px(220.0))
            .max_popup_height(px(180.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        (sl, ss, cl)
    };
    app.step_window(win, 16.0).expect("init");

    {
        let w = app.window_mut(win).expect("win");
        assert!(sel_long.open(w, false));
    }
    app.step_window(win, 16.0).expect("select long first frame");
    {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("select popup");
        let (_, vp, thumb) = find_scroll_area_and_thumb(w, panel);
        let thumb_r = w
            .node_motion(thumb)
            .rect_override()
            .expect("thumb rect override");
        assert_eq!(thumb_r[2], 3.0);
        assert!(thumb_r[3] > 0.0);
        assert_eq!(w.node_motion(thumb).opacity, Some(0.45));
        let vp_r = w.node_screen_rect(vp);
        let items_col = w.first_child(vp).expect("items col");
        let items_r = w.node_screen_rect(items_col);
        assert!((items_r.size.width.0 - vp_r.size.width.0).abs() <= 0.5);
        let row0 = w.first_child(items_col).expect("row 0");
        let row0_r = w.node_screen_rect(row0);
        assert!(
            ((vp_r.origin.x.0 + vp_r.size.width.0) - (row0_r.origin.x.0 + row0_r.size.width.0))
                .abs()
                <= 0.5
        );
        let meta_node = *w.children(row0).last().expect("meta node");
        let meta_r = w.node_screen_rect(meta_node);
        assert!(meta_r.origin.x.0 + meta_r.size.width.0 <= thumb_r[0] - 1.0);
    }
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close select long");

    {
        let w = app.window_mut(win).expect("win");
        assert!(sel_short.open(w, false));
    }
    app.step_window(win, 16.0)
        .expect("select short first frame");
    {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("short popup");
        let (_, _, thumb) = find_scroll_area_and_thumb(w, panel);
        let thumb_r = w.node_motion(thumb).rect_override().unwrap_or([0.0; 4]);
        assert_eq!(thumb_r, [0.0; 4]);
        assert_eq!(w.node_motion(thumb).opacity, Some(0.0));
    }
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close select short");

    {
        let w = app.window_mut(win).expect("win");
        assert!(combo_long.open(w, false));
    }
    app.step_window(win, 16.0).expect("combo long first frame");
    {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("combo popup");
        let (_, vp, thumb) = find_scroll_area_and_thumb(w, panel);
        let thumb_r = w
            .node_motion(thumb)
            .rect_override()
            .expect("thumb rect override");
        assert_eq!(thumb_r[2], 3.0);
        assert!(thumb_r[3] > 0.0);
        assert_eq!(w.node_motion(thumb).opacity, Some(0.45));
        let vp_r = w.node_screen_rect(vp);
        let list_col = w.first_child(vp).expect("list col");
        let list_r = w.node_screen_rect(list_col);
        assert!((list_r.size.width.0 - vp_r.size.width.0).abs() <= 0.5);
        let row0 = w.first_child(list_col).expect("row 0");
        let row0_r = w.node_screen_rect(row0);
        assert!(
            ((vp_r.origin.x.0 + vp_r.size.width.0) - (row0_r.origin.x.0 + row0_r.size.width.0))
                .abs()
                <= 0.5
        );
        let meta_node = *w.children(row0).last().expect("meta node");
        let meta_r = w.node_screen_rect(meta_node);
        assert!(meta_r.origin.x.0 + meta_r.size.width.0 <= thumb_r[0] - 1.0);
    }

    app.type_text(win, "19");
    app.step_window(win, 16.0).expect("combo filtered");
    {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("combo popup");
        let (_, _, thumb) = find_scroll_area_and_thumb(w, panel);
        let thumb_r = w.node_motion(thumb).rect_override().unwrap_or([0.0; 4]);
        assert_eq!(thumb_r, [0.0; 4]);
        assert_eq!(w.node_motion(thumb).opacity, Some(0.0));
    }
}

#[test]
fn r4_dropdown_and_context_menu_silent_initial_focus_vs_keyboard_open() {
    let (mut app, win, theme) = make_app(640.0, 480.0, true);
    let picked: Rc<RefCell<Vec<SmolStr>>> = Rc::new(RefCell::new(Vec::new()));

    let (anchor, ctx_zone) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let btn = Button::new("Menu").mount(&mut ctx, root).root();
        let cz = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(160.0), px(40.0)),
            VisualStyle::default(),
        );
        let pc = Rc::clone(&picked);
        ContextMenu::new(vec![
            MenuEntry::Item(MenuItem::new("c0", "Copy")),
            MenuEntry::Item(MenuItem::new("c1", "Paste")),
            MenuEntry::Item(MenuItem::new("c_dis", "Disabled").disabled(true)),
        ])
        .attach(&mut ctx, cz, move |id| pc.borrow_mut().push(id));
        (btn, cz)
    };
    app.step_window(win, 16.0).expect("init");

    let entries = || {
        vec![
            MenuEntry::Item(MenuItem::new("m0", "First")),
            MenuEntry::Item(MenuItem::new("m1", "Second")),
            MenuEntry::Item(MenuItem::new("m_dis", "Disabled").disabled(true)),
        ]
    };

    let mh = {
        let w = app.window_mut(win).expect("win");
        let _ = w.focus_node(anchor, false);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let pc = Rc::clone(&picked);
        DropdownMenu::new(entries()).open(&mut ctx, anchor, move |id| pc.borrow_mut().push(id))
    };
    app.step_window(win, 16.0).expect("pointer dd open");
    assert_eq!(app.focused_node(win), Some(mh.panel()));
    assert!(!app.focus_visible(win));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    assert!(picked.borrow().is_empty());
    assert!(app.window(win).expect("win").has_open_popups());

    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    assert!(app.focus_visible(win));
    let row0 = app.window(win).expect("win").children(mh.panel())[0];
    assert_eq!(app.focused_node(win), Some(row0));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0).expect("dd commit 0");
    assert_eq!(picked.borrow().as_slice(), &["m0"]);
    picked.borrow_mut().clear();

    let mh_up = {
        let w = app.window_mut(win).expect("win");
        let _ = w.focus_node(anchor, false);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let pc = Rc::clone(&picked);
        DropdownMenu::new(entries()).open(&mut ctx, anchor, move |id| pc.borrow_mut().push(id))
    };
    app.step_window(win, 16.0).expect("pointer dd up");
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    assert!(app.focus_visible(win));
    let row1 = app.window(win).expect("win").children(mh_up.panel())[1];
    assert_eq!(app.focused_node(win), Some(row1));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(picked.borrow().as_slice(), &["m1"]);
    picked.borrow_mut().clear();

    let (cx, cy) = center_pt(&app, win, ctx_zone);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(cx), px(cy)),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("ctx open");
    let ctx_panel = app
        .window(win)
        .expect("win")
        .top_popup_root()
        .expect("ctx panel");
    assert_eq!(app.focused_node(win), Some(ctx_panel));
    assert!(!app.focus_visible(win));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert!(picked.borrow().is_empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    assert!(app.focus_visible(win));
    let ctx_row1 = app.window(win).expect("win").children(ctx_panel)[1];
    assert_eq!(app.focused_node(win), Some(ctx_row1));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(picked.borrow().as_slice(), &["c1"]);
    picked.borrow_mut().clear();

    let mh_kb = {
        let w = app.window_mut(win).expect("win");
        assert!(w.focus_node(anchor, true));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let pc = Rc::clone(&picked);
        DropdownMenu::new(entries()).open(&mut ctx, anchor, move |id| pc.borrow_mut().push(id))
    };
    app.step_window(win, 16.0).expect("kb dd open");
    assert!(app.focus_visible(win));
    let kb_row0 = app.window(win).expect("win").children(mh_kb.panel())[0];
    assert_eq!(app.focused_node(win), Some(kb_row0));
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(picked.borrow().as_slice(), &["m0"]);
}

#[test]
fn r5_surface_roles_six_variants_and_settings_gear_icon() {
    let roles = [
        SurfaceRole::Canvas,
        SurfaceRole::GlassPanel,
        SurfaceRole::SectionCard,
        SurfaceRole::InputWell,
        SurfaceRole::Control,
        SurfaceRole::FlatRow,
    ];
    for (idx, role) in roles.iter().enumerate() {
        assert_eq!(*role as usize, idx);
    }
    let gear_file = format!("{}.{}", "gear", "svg");
    let gear_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets")
        .join("phosphor-icons")
        .join("assets")
        .join("regular")
        .join(gear_file);
    let gear_svg = std::fs::read_to_string(gear_path).expect("read gear icon");
    assert_eq!(IconName::Settings.svg_source(), gear_svg);
}

#[test]
fn r6_input_outside_click_window_blur_accessory_focus_and_mounted_focus() {
    let (mut app, win, theme) = make_app(720.0, 600.0, true);
    let focus_outs: Rc<Cell<usize>> = Rc::new(Cell::new(0));

    let (outside_plain, outside_handled, ti_mounted, search_h, secret_h, num_h) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(10.0)),
        );
        let plain = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(28.0)),
            VisualStyle::default(),
        );
        let handled = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(28.0)),
            VisualStyle::default(),
        );
        ctx.window
            .on_event(handled, EventPhase::Target, |_, _| Propagation::Stop);

        let ti = TextInput::new("init").focused(true).mount(&mut ctx, root);
        let srch = SearchInput::new("query").mount(&mut ctx, root);
        let sec = SecretInput::new("secret").mount(&mut ctx, root);
        let num = NumberInput::new(10.0).step(1.0).mount(&mut ctx, root);

        for tn in [
            ti.text_node(),
            srch.text_node(),
            sec.text_node(),
            num.text_node(),
        ] {
            let fo = Rc::clone(&focus_outs);
            ctx.window.on_event(tn, EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::FocusOut) {
                    fo.set(fo.get() + 1);
                }
                Propagation::Continue
            });
        }
        (plain, handled, ti, srch, sec, num)
    };
    app.step_window(win, 16.0).expect("mounted focus");

    assert_eq!(app.focused_node(win), Some(ti_mounted.text_node()));
    {
        let w = app.window(win).expect("win");
        let rest_vis = w.visual_style(ti_mounted.root()).expect("vis");
        assert_eq!(rest_vis.border.color, theme.palette.border_default);
        assert!(rest_vis.shadow.is_none());
    }

    let (px0, py0) = center_pt(&app, win, outside_plain);
    app.click(win, px0, py0);
    assert_eq!(app.focused_node(win), None);
    assert_eq!(focus_outs.get(), 1);

    {
        let w = app.window_mut(win).expect("win");
        assert!(ti_mounted.focus(w));
    }
    let (hx, hy) = center_pt(&app, win, outside_handled);
    app.click(win, hx, hy);
    assert_eq!(app.focused_node(win), None);
    assert_eq!(focus_outs.get(), 2);

    {
        let w = app.window_mut(win).expect("win");
        assert!(ti_mounted.focus(w));
    }
    app.inject_input(win, InputKind::WindowFocusChanged { focused: false });
    assert_eq!(app.focused_node(win), None);
    assert_eq!(focus_outs.get(), 3);
    app.inject_input(win, InputKind::WindowFocusChanged { focused: false });
    assert_eq!(app.focused_node(win), None);
    assert_eq!(focus_outs.get(), 3);

    {
        let w = app.window_mut(win).expect("win");
        assert!(search_h.focus(w));
    }
    let fo_before_acc = focus_outs.get();
    let (sx, sy) = center_pt(&app, win, search_h.clear_button());
    app.click(win, sx, sy);
    assert_eq!(app.focused_node(win), Some(search_h.text_node()));
    assert_eq!(focus_outs.get(), fo_before_acc);
    assert_eq!(search_h.value(app.window(win).expect("win")), "");

    {
        let w = app.window_mut(win).expect("win");
        assert!(secret_h.focus(w));
    }
    let fo_before_secret = focus_outs.get();
    let (tx, ty) = center_pt(&app, win, secret_h.toggle_button());
    app.click(win, tx, ty);
    assert_eq!(app.focused_node(win), Some(secret_h.text_node()));
    assert_eq!(focus_outs.get(), fo_before_secret);

    {
        let w = app.window_mut(win).expect("win");
        assert!(num_h.focus(w));
    }
    let fo_before_num = focus_outs.get();
    let (dec_btn, inc_btn) = {
        let w = app.window(win).expect("win");
        let step_wrap = *w.children(num_h.root()).last().expect("step wrap");
        let btns = w.children(step_wrap);
        (btns[0], btns[1])
    };
    let (dx, dy) = center_pt(&app, win, dec_btn);
    app.click(win, dx, dy);
    let (ix, iy) = center_pt(&app, win, inc_btn);
    app.click(win, ix, iy);
    assert_eq!(app.focused_node(win), Some(num_h.text_node()));
    assert_eq!(focus_outs.get(), fo_before_num);

    let (mut blink_app, blink_win, blink_theme) = make_app(400.0, 120.0, false);
    {
        let w = blink_app.window_mut(blink_win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&blink_theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let _ = TextInput::new("blink").focused(true).mount(&mut ctx, root);
    }
    blink_app.step_window(blink_win, 16.0).expect("blink 0");
    blink_app.step_window(blink_win, 600.0).expect("blink 1");
    blink_app.step_window(blink_win, 600.0).expect("blink 2");

    let modal_fo = Rc::new(Cell::new(0usize));
    let (modal, modal_ti, modal_empty) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let m = ModalShell::new("Trap Input")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let mti = TextInput::new("modal")
            .focused(true)
            .mount(&mut ctx, m.body());
        let me = ctx.mount_box(
            m.body(),
            LayoutStyle::default().size(px(120.0), px(28.0)),
            VisualStyle::default(),
        );
        let mfo = Rc::clone(&modal_fo);
        ctx.window
            .on_event(mti.text_node(), EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::FocusOut) {
                    mfo.set(mfo.get() + 1);
                }
                Propagation::Continue
            });
        (m, mti, me)
    };
    app.step_window(win, 16.0).expect("modal step");
    assert_eq!(app.focus_trap_depth(win), 1);
    assert_eq!(app.focused_node(win), Some(modal_ti.text_node()));

    let (mx, my) = center_pt(&app, win, modal_empty);
    app.click(win, mx, my);
    assert_eq!(app.focused_node(win), None);
    assert_eq!(modal_fo.get(), 1);
    assert_eq!(app.focus_trap_depth(win), 1);

    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("modal esc");
    assert!(!app.window(win).expect("win").is_alive(modal.panel()));
    assert_eq!(app.focus_trap_depth(win), 0);
}

#[test]
fn r8_pane_header_left_full_height_and_flush_bottom_underline_tab_bar() {
    let (mut app, win, theme) = make_app(640.0, 240.0, true);
    let _ = underline_tab_container_layout(&theme, ControlSize::Xs, true);
    let _ = underline_tab_item_layout(ControlSize::Xs, true);
    let _ = underline_tab_visual(&theme, true, false);
    let _ = underline_tab_state_style(&theme, true);
    let _ = underline_tab_indicator_layout();
    let _ = underline_tab_indicator_visual(&theme, true);

    let (hdr_root, hdr_left, mut flush_tabs, xs_tabs, sm_tabs) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let (hr, left, _) = PaneHeader::new().mount(&mut ctx, root);
        let ft = TabBar::new(
            vec![TabItem::new("a", "Overview"), TabItem::new("b", "Depth")],
            0,
        )
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount(&mut ctx, left);
        let xt = TabBar::new(vec![TabItem::new("x", "Xs")], 0)
            .size(ControlSize::Xs)
            .mount(&mut ctx, root);
        let st = TabBar::new(vec![TabItem::new("s", "Sm")], 0)
            .size(ControlSize::Sm)
            .mount(&mut ctx, root);
        (hr, left, ft, xt, st)
    };
    app.step_window(win, 16.0).expect("layout");

    let w = app.window(win).expect("win");
    let hdr_r = w.node_screen_rect(hdr_root);
    let left_r = w.node_screen_rect(hdr_left);
    let tab_bar_r = w.node_screen_rect(flush_tabs.root());
    assert!((hdr_r.size.height.0 - 32.0).abs() <= 0.5);
    assert!((left_r.size.height.0 - 31.0).abs() <= 0.5);
    assert!((tab_bar_r.size.height.0 - left_r.size.height.0).abs() <= 0.5);

    let tab0 = flush_tabs.tabs()[0];
    let ind0 = *w.children(tab0).last().expect("indicator");
    let ind_r = w.node_screen_rect(ind0);
    assert!((ind_r.size.height.0 - 2.0).abs() <= 0.5);
    assert!(
        ((ind_r.origin.y.0 + ind_r.size.height.0) - (left_r.origin.y.0 + left_r.size.height.0))
            .abs()
            <= 0.5
    );
    assert!((w.node_screen_rect(xs_tabs.root()).size.height.0 - 24.0).abs() <= 0.5);
    assert!((w.node_screen_rect(sm_tabs.root()).size.height.0 - 28.0).abs() <= 0.5);

    {
        let w = app.window_mut(win).expect("win");
        w.remove_node(ind0);
        assert!(flush_tabs.set_active(w, 1, &theme));
    }
}

#[test]
fn r9_toast_host_top_center_44px_column_reverse_max_3_and_from_top() {
    let (mut app, win, theme) = make_app(960.0, 600.0, false);
    let under_clicks = Rc::new(Cell::new(0usize));
    let uc = Rc::clone(&under_clicks);
    let (mut host, under_btn) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().relative());
        let btn = Button::new("UnderBand")
            .mount_with(&mut ctx, root, move || uc.set(uc.get() + 1))
            .root();
        let l = ctx
            .window
            .layout_style(btn)
            .expect("btn lay")
            .absolute()
            .inset_xy(px(20.0), px(48.0));
        let _ = ctx.window.set_layout_style(btn, l);
        (ToastHost::mount(&mut ctx), btn)
    };
    app.step_window(win, 16.0).expect("init toast host");

    let mut toast_ids = Vec::new();
    {
        let w = app.window_mut(win).expect("win");
        for i in 0..4 {
            toast_ids.push(host.push(
                w,
                ToastItem::new(ToastTone::Info, format!("Toast {i}")),
                &theme,
            ));
        }
    }
    app.step_window(win, 16.0).expect("enter frame");

    {
        let w = app.window(win).expect("win");
        let stack = host.root();
        let wrapper = w.parent(stack).expect("wrapper");
        assert_eq!(w.parent(wrapper), Some(w.portal_root()));
        assert!(w.is_pointer_transparent(wrapper));
        assert!(w.is_pointer_transparent(stack));

        let wrap_r = w.node_screen_rect(wrapper);
        let stack_r = w.node_screen_rect(stack);
        assert!((wrap_r.origin.y.0 - 48.0).abs() <= 0.5);
        assert!((stack_r.size.width.0 - 320.0).abs() <= 0.5);
        let stack_cx = stack_r.origin.x.0 + stack_r.size.width.0 * 0.5;
        assert!((stack_cx - 480.0).abs() <= 0.5);

        let cards = w.children(stack);
        assert_eq!(cards.len(), 4);
        let newest = cards[3];
        let prev = cards[2];
        let newest_r = w.node_screen_rect(newest);
        let prev_r = w.node_screen_rect(prev);
        assert!(newest_r.origin.y.0 < prev_r.origin.y.0);
        assert!(w.node_motion(newest).translate.y < 0.0);
    }

    for _ in 0..20 {
        app.step_window(win, 16.0).expect("settle toast");
    }
    let (card_newest, card_mid, close_newest) = {
        let w = app.window(win).expect("win");
        let cards = w.children(host.root());
        assert_eq!(cards.len(), 3);
        assert!(w.node_motion(cards[2]).translate.y.abs() <= 0.05);
        let close_btn = *w.children(cards[2]).last().expect("toast close btn");
        (cards[2], cards[1], close_btn)
    };

    let (ux, uy) = center_pt(&app, win, under_btn);
    app.click(win, ux, uy);
    assert_eq!(under_clicks.get(), 1);

    let (cx, cy) = center_pt(&app, win, close_newest);
    app.click(win, cx, cy);
    app.step_window(win, 16.0).expect("close exit mid");
    {
        let m = app.window(win).expect("win").node_motion(card_newest);
        assert!(m.translate.y < 0.0);
        assert_eq!(m.translate.x, 0.0);
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(host.dismiss(w, toast_ids[2], &theme));
    }
    app.step_window(win, 16.0).expect("dismiss exit mid");
    {
        let m = app.window(win).expect("win").node_motion(card_mid);
        assert!(m.translate.y < 0.0);
        assert_eq!(m.translate.x, 0.0);
    }

    host.clear(app.window_mut(win).expect("win"), &theme);

    let (mut obs_app, obs_win, obs_theme) = make_app(300.0, 200.0, true);
    {
        let w = obs_app.window_mut(obs_win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&obs_theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let n1 = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        );
        let n2 = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        );
        ctx.window.on_layout_change(n1, move |_, win| {
            win.remove_node(n2);
        });
        ctx.window.on_layout_change(n2, move |_, win| {
            win.remove_node(n1);
        });
    }
    obs_app.step_window(obs_win, 16.0).expect("obs flush");
}
