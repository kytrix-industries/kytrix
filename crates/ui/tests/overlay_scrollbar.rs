use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui::{
    animation::{Easing, MotionRefresh, MotionTable, PropertyKind, RepeatMode, TransitionCurve},
    color::Color,
    controls::{
        button::Button,
        navigation::ScrollArea,
        scrollbar::{
            CORNER_CLEARANCE_PX, EDGE_INSET_PX, EXPAND_LEN_EACH_END_PX, EXPANDED_MIN_LEN_PX,
            HIT_TARGET_THICKNESS_PX, HOVER_OPACITY, HOVER_ZONE_PX, OverlayScrollbar,
            REST_MIN_LEN_PX, REST_OPACITY, ScrollbarAxis, THUMB_EXPANDED_THICKNESS_PX,
            THUMB_REST_THICKNESS_PX, WHEEL_PULSE_OPACITY,
        },
        select::{Combobox, Select, SelectOption},
        virtual_list::{VirtualList, VirtualListModel},
    },
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        depth_bar::{DepthRow, DepthSide},
    },
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{
        Affine2D, CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor,
        px,
    },
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{Hitbox, HitboxList, NodeId, ScrollAxes},
};

fn approx(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn approx_rect(a: [f32; 4], b: [f32; 4], eps: f32) {
    assert!(
        approx(a[0], b[0], eps)
            && approx(a[1], b[1], eps)
            && approx(a[2], b[2], eps)
            && approx(a[3], b[3], eps),
        "rect mismatch: got {a:?}, expected {b:?} (eps={eps})"
    );
}

fn color_approx(a: Color, b: Color, eps: f32) -> bool {
    let pa = a.to_premul_linear();
    let pb = b.to_premul_linear();
    approx(pa[0], pb[0], eps)
        && approx(pa[1], pb[1], eps)
        && approx(pa[2], pb[2], eps)
        && approx(pa[3], pb[3], eps)
}

fn move_ptr(
    app: &mut HeadlessApp,
    win: ui::tree::WindowId,
    x: f32,
    y: f32,
) -> ui::interaction::DispatchOutcome {
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(x), px(y)),
            modifiers: Modifiers::empty(),
        },
    )
}

fn down_ptr(app: &mut HeadlessApp, win: ui::tree::WindowId, x: f32, y: f32, button: PointerButton) {
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(x), px(y)),
            button,
            modifiers: Modifiers::empty(),
        },
    );
}

fn up_ptr(app: &mut HeadlessApp, win: ui::tree::WindowId, x: f32, y: f32, button: PointerButton) {
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(x), px(y)),
            button,
            modifiers: Modifiers::empty(),
        },
    );
}

fn scroll_at(app: &mut HeadlessApp, win: ui::tree::WindowId, x: f32, y: f32, dx: f32, dy: f32) {
    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(x), px(y)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
}

fn mount_clickable_box(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    on_click: impl FnMut() + 'static,
) -> NodeId {
    let node = ctx.mount_box(parent, layout, VisualStyle::default());
    let cb = Rc::new(RefCell::new(on_click));
    ctx.window.on_event(node, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            }
        ) {
            (cb.borrow_mut())();
            Propagation::Stop
        } else {
            Propagation::Continue
        }
    });
    node
}

fn find_scroll_area_thumb(w: &ui::app::Window, panel: NodeId) -> (NodeId, NodeId, NodeId) {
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
fn rest_geometry_non_overflow_hiding_and_mid_drag_collapse() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-rest-hide",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (sa_prop, sa_min, sa_fit, manual_host, manual_sb) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(16.0), px(0.0)),
        );

        let sa_prop = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(140.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_prop.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(300.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let sa_min = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(120.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_min.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(2000.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let sa_fit = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(120.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_fit.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(80.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let manual_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(120.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let manual_sb = OverlayScrollbar::vertical().mount(&mut ctx, manual_host, |_| {});
        (sa_prop, sa_min, sa_fit, manual_host, manual_sb)
    };

    app.step_window(win, 16.0).expect("layout");

    {
        let w = app.window(win).expect("win");
        let prop_sb = sa_prop.vertical_scrollbar().expect("vertical sb");
        assert!(prop_sb.is_visible());
        assert!(!prop_sb.is_expanded());
        assert!(!prop_sb.is_dragging());
        let outer_kids = w.children(sa_prop.outer());
        assert_eq!(outer_kids.len(), 3);
        assert_eq!(outer_kids[0], sa_prop.viewport());
        assert_eq!(outer_kids[1], prop_sb.thumb());
        assert_eq!(outer_kids[2], prop_sb.hit_target());
        assert!(w.is_pointer_transparent(prop_sb.thumb()));
        assert!(!w.is_pointer_transparent(prop_sb.hit_target()));

        let host_r = w.node_screen_rect(sa_prop.outer());
        let track = host_r.size.height.0 - EDGE_INSET_PX * 2.0;
        let expected_len = (120.0 / 300.0) * track;
        let thumb_r = w
            .node_motion(prop_sb.thumb())
            .rect_override()
            .expect("prop thumb rect");
        approx_rect(
            thumb_r,
            [
                host_r.origin.x.0 + host_r.size.width.0 - EDGE_INSET_PX - THUMB_REST_THICKNESS_PX,
                host_r.origin.y.0 + EDGE_INSET_PX,
                THUMB_REST_THICKNESS_PX,
                expected_len,
            ],
            0.05,
        );
        assert_eq!(w.node_motion(prop_sb.thumb()).opacity, Some(REST_OPACITY));

        let min_sb = sa_min.vertical_scrollbar().expect("min sb");
        let min_host_r = w.node_screen_rect(sa_min.outer());
        let min_thumb_r = w
            .node_motion(min_sb.thumb())
            .rect_override()
            .expect("min thumb rect");
        approx_rect(
            min_thumb_r,
            [
                min_host_r.origin.x.0 + min_host_r.size.width.0
                    - EDGE_INSET_PX
                    - THUMB_REST_THICKNESS_PX,
                min_host_r.origin.y.0 + EDGE_INSET_PX,
                THUMB_REST_THICKNESS_PX,
                REST_MIN_LEN_PX,
            ],
            0.05,
        );

        let fit_sb = sa_fit.vertical_scrollbar().expect("fit sb");
        assert!(!fit_sb.is_visible());
        assert!(!fit_sb.is_expanded());
        assert_eq!(
            w.node_motion(fit_sb.thumb()).rect_override(),
            Some([0.0; 4])
        );
        assert_eq!(w.node_motion(fit_sb.thumb()).opacity, Some(0.0));
        assert_eq!(
            w.node_motion(fit_sb.hit_target()).rect_override(),
            Some([0.0; 4])
        );
        let fit_r = w.node_screen_rect(sa_fit.outer());
        let hit = w.hit_test(LogicalPoint::new(
            px(fit_r.origin.x.0 + fit_r.size.width.0 - 4.0),
            px(fit_r.origin.y.0 + 16.0),
        ));
        assert_ne!(hit, Some(fit_sb.hit_target()));
        assert_ne!(hit, Some(fit_sb.thumb()));
    }

    let fit_r = app.window(win).unwrap().node_screen_rect(sa_fit.outer());
    move_ptr(
        &mut app,
        win,
        fit_r.origin.x.0 + fit_r.size.width.0 - 4.0,
        fit_r.origin.y.0 + 16.0,
    );
    app.step_window(win, 50.0).expect("hover hidden");
    assert!(!sa_fit.vertical_scrollbar().unwrap().is_expanded());

    let man_r = app.window(win).unwrap().node_screen_rect(manual_host);
    {
        let w = app.window_mut(win).unwrap();
        manual_sb.sync(w, 120.0, 120.0, 0.0);
        assert!(!manual_sb.is_visible());
    }
    move_ptr(
        &mut app,
        win,
        man_r.origin.x.0 + man_r.size.width.0 - 4.0,
        man_r.origin.y.0 + 20.0,
    );
    {
        let w = app.window_mut(win).unwrap();
        manual_sb.sync(w, 120.0, 360.0, 0.0);
        assert!(manual_sb.is_visible());
        assert!(manual_sb.is_expanded());
        manual_sb.sync(w, 120.0, 360.0, 0.0);
        manual_sb.sync(w, 120.01, 360.01, 0.01);
    }
    app.step_window(win, 16.0).expect("revealed expanded");

    let hit_r = app
        .window(win)
        .unwrap()
        .node_motion(manual_sb.hit_target())
        .rect_override()
        .expect("manual hit");
    down_ptr(
        &mut app,
        win,
        hit_r[0] + hit_r[2] * 0.5,
        hit_r[1] + hit_r[3] * 0.5,
        PointerButton::Primary,
    );
    assert!(manual_sb.is_dragging());
    assert_eq!(
        app.window(win).unwrap().pointer_capture(),
        Some(manual_sb.hit_target())
    );

    {
        let w = app.window_mut(win).unwrap();
        manual_sb.sync(w, 120.0, 100.0, 0.0);
    }
    assert!(!manual_sb.is_visible());
    assert!(!manual_sb.is_expanded());
    assert!(!manual_sb.is_dragging());
    assert_eq!(app.window(win).unwrap().pointer_capture(), None);
    assert_eq!(
        app.window(win)
            .unwrap()
            .node_motion(manual_sb.thumb())
            .rect_override(),
        Some([0.0; 4])
    );
    assert_eq!(
        app.window(win)
            .unwrap()
            .node_motion(manual_sb.thumb())
            .opacity,
        Some(0.0)
    );
    assert_eq!(
        app.window(win)
            .unwrap()
            .node_motion(manual_sb.hit_target())
            .rect_override(),
        Some([0.0; 4])
    );
}

#[test]
fn edge_hover_expansion_reduce_motion_and_empty_track_click_through() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-hover-click-through",
            LogicalSize::new(px(460.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let row_clicks = Rc::new(Cell::new(0u32));
    let (sa, short_host, short_sb, mid_btn, top_btn) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(16.0), px(0.0)),
        );

        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(180.0), px(160.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let col = ctx.mount_box(
            sa.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .gap(px(0.0), px(4.0)),
            VisualStyle::default(),
        );
        let rc0 = Rc::clone(&row_clicks);
        let top_btn = Button::new("Top Row")
            .full_width(true)
            .mount_with(&mut ctx, col, move || rc0.set(rc0.get() + 1))
            .root();
        let rc1 = Rc::clone(&row_clicks);
        let mid_btn = mount_clickable_box(
            &mut ctx,
            col,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(110.0))
                .flex_shrink(0.0),
            move || rc1.set(rc1.get() + 10),
        );
        ctx.mount_box(
            col,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(500.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let short_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(28.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let short_sb = OverlayScrollbar::vertical().mount(&mut ctx, short_host, |_| {});
        (sa, short_host, short_sb, mid_btn, top_btn)
    };

    app.step_window(win, 16.0).expect("layout");
    {
        let w = app.window_mut(win).unwrap();
        short_sb.sync(w, 28.0, 200.0, 0.0);
    }
    app.step_window(win, 16.0).expect("short sb");

    let sb = sa.vertical_scrollbar().unwrap().clone();
    let host_r = app.window(win).unwrap().node_screen_rect(sa.outer());
    let host_right = host_r.origin.x.0 + host_r.size.width.0;
    let host_y = host_r.origin.y.0;
    let track = host_r.size.height.0 - EDGE_INSET_PX * 2.0;
    let rest_r = app
        .window(win)
        .unwrap()
        .node_motion(sb.thumb())
        .rect_override()
        .unwrap();
    let expected_exp_len = (rest_r[3] + EXPAND_LEN_EACH_END_PX * 2.0)
        .max(EXPANDED_MIN_LEN_PX.min(track))
        .min(track);

    move_ptr(
        &mut app,
        win,
        host_right - HOVER_ZONE_PX - 1.5,
        host_y + 30.0,
    );
    app.step_window(win, 20.0).expect("outside zone");
    assert!(!sb.is_expanded());

    move_ptr(
        &mut app,
        win,
        host_right - HOVER_ZONE_PX + 1.0,
        host_y + 30.0,
    );
    let mid = app.step_window(win, 70.0).expect("mid hover expand");
    assert!(mid.motion_only_update && !mid.did_layout && !mid.did_paint);
    {
        let w = app.window(win).unwrap();
        assert!(sb.is_expanded());
        let mr = w.node_motion(sb.thumb()).rect_override().unwrap();
        assert!(
            mr[2] > THUMB_REST_THICKNESS_PX + 0.1 && mr[2] < THUMB_EXPANDED_THICKNESS_PX - 0.1,
            "mid-flight width expected between 3 and 6, got {}",
            mr[2]
        );
        assert!(
            approx(mr[0] + mr[2], host_right - EDGE_INSET_PX, 0.05),
            "right edge must stay flush at edge - 2px: mr={mr:?}, right={host_right}"
        );
        assert!(
            mr[3] > rest_r[3] + 0.1 && mr[3] < expected_exp_len - 0.1,
            "mid-flight length expected between {} and {}, got {}",
            rest_r[3],
            expected_exp_len,
            mr[3]
        );
        let op = w.node_motion(sb.thumb()).opacity.unwrap();
        assert!(op > REST_OPACITY + 0.01 && op < HOVER_OPACITY - 0.01);
        let fill = w.node_motion(sb.thumb()).fill.unwrap();
        assert!(
            !color_approx(fill, theme.palette.text_muted, 0.01)
                && !color_approx(fill, theme.palette.text_secondary, 0.01)
        );
    }

    app.step_window(win, 90.0).expect("hover settled");
    {
        let w = app.window(win).unwrap();
        let er = w.node_motion(sb.thumb()).rect_override().unwrap();
        approx_rect(
            er,
            [
                host_right - EDGE_INSET_PX - THUMB_EXPANDED_THICKNESS_PX,
                host_y + EDGE_INSET_PX,
                THUMB_EXPANDED_THICKNESS_PX,
                expected_exp_len,
            ],
            0.05,
        );
        assert_eq!(w.node_motion(sb.thumb()).opacity, Some(HOVER_OPACITY));
        let fill = w.node_motion(sb.thumb()).fill.unwrap();
        assert!(color_approx(fill, theme.palette.text_secondary, 0.01));

        let hit_r = w.node_motion(sb.hit_target()).rect_override().unwrap();
        approx_rect(
            hit_r,
            [
                host_right - HIT_TARGET_THICKNESS_PX,
                host_y + EDGE_INSET_PX,
                HIT_TARGET_THICKNESS_PX,
                expected_exp_len,
            ],
            0.05,
        );
    }

    let top_r = app.window(win).unwrap().node_screen_rect(top_btn);
    app.click(
        win,
        host_right - HOVER_ZONE_PX + 1.0,
        top_r.origin.y.0 + top_r.size.height.0 * 0.5,
    );
    assert_eq!(row_clicks.get(), 1);

    let mid_r = app.window(win).unwrap().node_screen_rect(mid_btn);
    let empty_track_y = (mid_r.origin.y.0 + mid_r.size.height.0 - 10.0)
        .max(host_y + EDGE_INSET_PX + expected_exp_len + 8.0);
    app.click(win, host_right - 4.0, empty_track_y);
    assert_eq!(row_clicks.get(), 11);

    let short_r = app.window(win).unwrap().node_screen_rect(short_host);
    move_ptr(
        &mut app,
        win,
        short_r.origin.x.0 + short_r.size.width.0 - 3.0,
        short_r.origin.y.0 + 10.0,
    );
    app.step_window(win, 160.0).expect("short expand");
    let short_exp = app
        .window(win)
        .unwrap()
        .node_motion(short_sb.thumb())
        .rect_override()
        .unwrap();
    let short_track = short_r.size.height.0 - EDGE_INSET_PX * 2.0;
    assert!(approx(short_exp[3], short_track, 0.05));

    app.window_mut(win).unwrap().set_reduce_motion(true);
    move_ptr(&mut app, win, 4.0, 4.0);
    app.step_window(win, 1.0).expect("reduce motion collapse");
    assert!(!app.window(win).unwrap().has_active_animations());
    assert!(!sb.is_expanded());
    assert!(approx(
        app.window(win)
            .unwrap()
            .node_motion(sb.thumb())
            .rect_override()
            .unwrap()[2],
        THUMB_REST_THICKNESS_PX,
        0.01
    ));
    assert_eq!(
        app.window(win).unwrap().node_motion(sb.thumb()).opacity,
        Some(REST_OPACITY)
    );

    move_ptr(&mut app, win, host_right - 4.0, host_y + 30.0);
    app.step_window(win, 1.0).expect("reduce motion expand");
    assert!(!app.window(win).unwrap().has_active_animations());
    assert!(sb.is_expanded());
    assert!(approx(
        app.window(win)
            .unwrap()
            .node_motion(sb.thumb())
            .rect_override()
            .unwrap()[2],
        THUMB_EXPANDED_THICKNESS_PX,
        0.01
    ));
    assert_eq!(
        app.window(win).unwrap().node_motion(sb.thumb()).opacity,
        Some(HOVER_OPACITY)
    );
}

#[test]
fn hit_target_cursor_capture_outside_strip_drag_and_cancel() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-drag-capture",
            LogicalSize::new(px(420.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let btn_clicks = Rc::new(Cell::new(0u32));
    let (sa, _) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(24.0))),
        );
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(220.0), px(160.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let col = ctx.mount_box(
            sa.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let bc = Rc::clone(&btn_clicks);
        mount_clickable_box(
            &mut ctx,
            col,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(80.0))
                .flex_shrink(0.0),
            move || bc.set(bc.get() + 1),
        );
        ctx.mount_box(
            col,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(400.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        (sa, col)
    };

    app.step_window(win, 16.0).expect("layout");
    let sb = sa.vertical_scrollbar().unwrap().clone();
    let host_r = app.window(win).unwrap().node_screen_rect(sa.outer());
    let hit_r = app
        .window(win)
        .unwrap()
        .node_motion(sb.hit_target())
        .rect_override()
        .unwrap();

    let hit_x = hit_r[0] + hit_r[2] * 0.5;
    let hit_y = hit_r[1] + hit_r[3] * 0.5;
    let hover_out = move_ptr(&mut app, win, hit_x, hit_y);
    assert_eq!(hover_out.cursor, Cursor::Pointer);
    assert_eq!(
        app.window(win)
            .unwrap()
            .hit_test(LogicalPoint::new(px(hit_x), px(hit_y))),
        Some(sb.hit_target())
    );
    app.step_window(win, 160.0).expect("hover expand");

    down_ptr(&mut app, win, hit_x, hit_y, PointerButton::Secondary);
    assert!(!sb.is_dragging());
    up_ptr(&mut app, win, hit_x, hit_y, PointerButton::Secondary);

    down_ptr(&mut app, win, hit_x, hit_y, PointerButton::Primary);
    assert!(sb.is_dragging());
    assert!(sb.is_expanded());
    assert_eq!(
        app.window(win).unwrap().pointer_capture(),
        Some(sb.hit_target())
    );
    assert_eq!(
        app.window(win).unwrap().node_motion(sb.thumb()).opacity,
        Some(1.0)
    );
    app.step_window(win, 16.0).expect("drag start");

    let track = host_r.size.height.0 - EDGE_INSET_PX * 2.0;
    let usable = (track - hit_r[3]).max(1.0);
    let max_off = 480.0 - 160.0;
    let delta_y = 40.0;
    let expected_off = (delta_y * (max_off / usable)).clamp(0.0, max_off);

    move_ptr(&mut app, win, host_r.origin.x.0 - 60.0, hit_y + delta_y);
    app.step_window(win, 16.0).expect("drag outside strip");
    assert!(sb.is_dragging());
    assert!(sb.is_expanded());
    let actual_off = app.window(win).unwrap().scroll_offset(sa.viewport()).y.0;
    assert!(
        approx(actual_off, expected_off, 0.25),
        "1:1 drag mismatch: got {actual_off}, expected {expected_off}"
    );

    up_ptr(
        &mut app,
        win,
        host_r.origin.x.0 - 60.0,
        hit_y + delta_y,
        PointerButton::Primary,
    );
    assert_eq!(btn_clicks.get(), 0);
    assert!(!sb.is_dragging());
    assert_eq!(app.window(win).unwrap().pointer_capture(), None);
    app.step_window(win, 160.0)
        .expect("collapse after outside up");
    assert!(!sb.is_expanded());
    assert_eq!(
        app.window(win).unwrap().node_motion(sb.thumb()).opacity,
        Some(REST_OPACITY)
    );

    let hit_r2 = app
        .window(win)
        .unwrap()
        .node_motion(sb.hit_target())
        .rect_override()
        .unwrap();
    let hx2 = hit_r2[0] + hit_r2[2] * 0.5;
    let hy2 = hit_r2[1] + hit_r2[3] * 0.5;
    down_ptr(&mut app, win, hx2, hy2, PointerButton::Primary);
    assert!(sb.is_dragging());
    up_ptr(&mut app, win, hx2, hy2, PointerButton::Primary);
    assert!(!sb.is_dragging());
    app.step_window(win, 160.0)
        .expect("up inside strip stays expanded");
    assert!(sb.is_expanded());
    assert_eq!(
        app.window(win).unwrap().node_motion(sb.thumb()).opacity,
        Some(HOVER_OPACITY)
    );

    down_ptr(&mut app, win, hx2, hy2, PointerButton::Primary);
    assert!(sb.is_dragging());
    app.inject_input(win, InputKind::PointerCancel);
    assert!(!sb.is_dragging());
    assert_eq!(app.window(win).unwrap().pointer_capture(), None);
}

#[test]
fn simultaneous_scroll_mid_flight_hover_and_wheel_pulse_timing() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-midflight-and-pulse",
            LogicalSize::new(px(460.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (sa, manual_sb) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(16.0), px(0.0)),
        );
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(160.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(600.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let manual_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(160.0), px(120.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let manual_sb = OverlayScrollbar::vertical().mount(&mut ctx, manual_host, |_| {});
        (sa, manual_sb)
    };

    app.step_window(win, 16.0).expect("layout");
    {
        let w = app.window_mut(win).unwrap();
        manual_sb.sync(w, 120.0, 500.0, 120.0);
        assert_eq!(w.node_motion(manual_sb.thumb()).opacity, Some(REST_OPACITY));
        manual_sb.sync(w, 120.0, 800.0, 120.0);
        assert_eq!(w.node_motion(manual_sb.thumb()).opacity, Some(REST_OPACITY));
    }

    let sb = sa.vertical_scrollbar().unwrap().clone();
    let host_r = app.window(win).unwrap().node_screen_rect(sa.outer());
    let cx = host_r.origin.x.0 + 30.0;
    let cy = host_r.origin.y.0 + 40.0;

    scroll_at(&mut app, win, cx, cy, 0.0, 80.0);
    app.step_window(win, 16.0).expect("wheel pulse start");
    {
        let w = app.window(win).unwrap();
        assert_eq!(w.node_motion(sb.thumb()).opacity, Some(WHEEL_PULSE_OPACITY));
        assert!(approx(
            w.node_motion(sb.thumb()).rect_override().unwrap()[2],
            THUMB_REST_THICKNESS_PX,
            0.01
        ));
    }

    app.step_window(win, 250.0).expect("within hold delay");
    {
        let w = app.window(win).unwrap();
        assert!(approx(
            w.node_motion(sb.thumb()).opacity.unwrap(),
            WHEEL_PULSE_OPACITY,
            0.01
        ));
        assert!(approx(
            w.node_motion(sb.thumb()).rect_override().unwrap()[2],
            THUMB_REST_THICKNESS_PX,
            0.01
        ));
    }

    app.step_window(win, 350.0).expect("mid decay");
    {
        let w = app.window(win).unwrap();
        let op = w.node_motion(sb.thumb()).opacity.unwrap();
        assert!(
            op > REST_OPACITY + 0.01 && op < WHEEL_PULSE_OPACITY - 0.01,
            "mid-decay opacity expected in (0.45, 0.78), got {op}"
        );
        assert!(approx(
            w.node_motion(sb.thumb()).rect_override().unwrap()[2],
            THUMB_REST_THICKNESS_PX,
            0.01
        ));
    }

    app.step_window(win, 250.0).expect("decay complete");
    {
        let w = app.window(win).unwrap();
        assert!(approx(
            w.node_motion(sb.thumb()).opacity.unwrap(),
            REST_OPACITY,
            0.01
        ));
        assert!(approx(
            w.node_motion(sb.thumb()).rect_override().unwrap()[2],
            THUMB_REST_THICKNESS_PX,
            0.01
        ));
    }

    move_ptr(
        &mut app,
        win,
        host_r.origin.x.0 + host_r.size.width.0 - 4.0,
        cy,
    );
    app.step_window(win, 60.0).expect("mid hover");
    let w_before_scroll = app
        .window(win)
        .unwrap()
        .node_motion(sb.thumb())
        .rect_override()
        .unwrap()[2];
    let y_before_scroll = app
        .window(win)
        .unwrap()
        .node_motion(sb.thumb())
        .rect_override()
        .unwrap()[1];
    assert!(
        w_before_scroll > THUMB_REST_THICKNESS_PX + 0.1
            && w_before_scroll < THUMB_EXPANDED_THICKNESS_PX - 0.1
    );

    scroll_at(&mut app, win, cx, cy, 0.0, 120.0);
    app.step_window(win, 16.0).expect("scroll during hover");
    let rect_after_scroll = app
        .window(win)
        .unwrap()
        .node_motion(sb.thumb())
        .rect_override()
        .unwrap();
    assert!(rect_after_scroll[1] > y_before_scroll + 2.0);
    assert!(
        rect_after_scroll[2] >= w_before_scroll
            && rect_after_scroll[2] < THUMB_EXPANDED_THICKNESS_PX,
        "width animation must continue smoothly across scroll: before={w_before_scroll}, after={}",
        rect_after_scroll[2]
    );
    assert!(
        app.window(win)
            .unwrap()
            .has_active_animations_for(sb.thumb())
    );

    app.step_window(win, 100.0).expect("hover settle");
    assert!(approx(
        app.window(win)
            .unwrap()
            .node_motion(sb.thumb())
            .rect_override()
            .unwrap()[2],
        THUMB_EXPANDED_THICKNESS_PX,
        0.05
    ));
}

#[test]
fn horizontal_both_axes_corner_clearance_nested_resync_and_reversed() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-axes-reversed",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::new(1.25),
        )
        .expect("window");

    let rev_h_offs = Rc::new(RefCell::new(Vec::<f32>::new()));
    let rev_v_offs = Rc::new(RefCell::new(Vec::<f32>::new()));
    let (sa_horiz, sa_both, nested_sa, outer_sa, rev_h_host, rev_h_sb, rev_v_host, rev_v_sb) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(12.0)),
        );
        let top_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );

        let sa_horiz = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(160.0), px(90.0)))
            .axes(ScrollAxes::Horizontal)
            .mount(&mut ctx, top_row);
        ctx.mount_box(
            sa_horiz.viewport(),
            LayoutStyle::default()
                .width(px(480.0))
                .height(px(60.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let sa_both = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(160.0), px(120.0)))
            .axes(ScrollAxes::Both)
            .mount(&mut ctx, top_row);
        ctx.mount_box(
            sa_both.viewport(),
            LayoutStyle::default()
                .width(px(320.0))
                .height(px(240.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let outer_sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(180.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, top_row);
        let nested_sa = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .size(px(150.0), px(80.0))
                    .flex_shrink(0.0),
            )
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, outer_sa.viewport());
        ctx.mount_box(
            nested_sa.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(240.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.mount_box(
            outer_sa.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(180.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let bot_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let rev_h_host = ctx.mount_box(
            bot_row,
            LayoutStyle::default()
                .size(px(200.0), px(80.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let rh = Rc::clone(&rev_h_offs);
        let rev_h_sb = OverlayScrollbar::horizontal()
            .reversed(true)
            .corner_clearance(CORNER_CLEARANCE_PX)
            .mount(&mut ctx, rev_h_host, move |off| rh.borrow_mut().push(off));

        let rev_v_host = ctx.mount_box(
            bot_row,
            LayoutStyle::default()
                .size(px(120.0), px(140.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let rv = Rc::clone(&rev_v_offs);
        let rev_v_sb =
            OverlayScrollbar::vertical()
                .reversed(true)
                .mount(&mut ctx, rev_v_host, move |off| rv.borrow_mut().push(off));

        (
            sa_horiz, sa_both, nested_sa, outer_sa, rev_h_host, rev_h_sb, rev_v_host, rev_v_sb,
        )
    };

    app.step_window(win, 16.0).expect("layout");
    {
        let w = app.window_mut(win).unwrap();
        rev_h_sb.sync(w, 200.0, 500.0, 0.0);
        rev_v_sb.sync(w, 140.0, 420.0, 0.0);
    }
    app.step_window(win, 16.0).expect("sync reversed");

    let h_sb = sa_horiz.horizontal_scrollbar().unwrap().clone();
    assert!(sa_horiz.vertical_scrollbar().is_none());
    let h_host_r = app.window(win).unwrap().node_screen_rect(sa_horiz.outer());
    let h_track = h_host_r.size.width.0 - EDGE_INSET_PX * 2.0;
    let h_rest_len = (160.0 / 480.0) * h_track;
    approx_rect(
        app.window(win)
            .unwrap()
            .node_motion(h_sb.thumb())
            .rect_override()
            .unwrap(),
        [
            h_host_r.origin.x.0 + EDGE_INSET_PX,
            h_host_r.origin.y.0 + h_host_r.size.height.0 - EDGE_INSET_PX - THUMB_REST_THICKNESS_PX,
            h_rest_len,
            THUMB_REST_THICKNESS_PX,
        ],
        0.05,
    );

    let h_hit = app
        .window(win)
        .unwrap()
        .node_motion(h_sb.hit_target())
        .rect_override()
        .unwrap();
    down_ptr(
        &mut app,
        win,
        h_hit[0] + h_hit[2] * 0.5,
        h_hit[1] + h_hit[3] * 0.5,
        PointerButton::Primary,
    );
    move_ptr(
        &mut app,
        win,
        h_hit[0] + h_hit[2] * 0.5 + 30.0,
        h_hit[1] + h_hit[3] * 0.5,
    );
    up_ptr(
        &mut app,
        win,
        h_hit[0] + h_hit[2] * 0.5 + 30.0,
        h_hit[1] + h_hit[3] * 0.5,
        PointerButton::Primary,
    );
    app.step_window(win, 16.0).expect("horiz drag");
    assert!(
        app.window(win)
            .unwrap()
            .scroll_offset(sa_horiz.viewport())
            .x
            .0
            > 50.0
    );

    let bv = sa_both.vertical_scrollbar().unwrap().clone();
    let bh = sa_both.horizontal_scrollbar().unwrap().clone();
    let both_r = app.window(win).unwrap().node_screen_rect(sa_both.outer());
    let bv_track = both_r.size.height.0 - EDGE_INSET_PX * 2.0 - CORNER_CLEARANCE_PX;
    let bh_track = both_r.size.width.0 - EDGE_INSET_PX * 2.0 - CORNER_CLEARANCE_PX;
    let bv_r = app
        .window(win)
        .unwrap()
        .node_motion(bv.thumb())
        .rect_override()
        .unwrap();
    let bh_r = app
        .window(win)
        .unwrap()
        .node_motion(bh.thumb())
        .rect_override()
        .unwrap();
    assert!(approx(bv_r[3], (120.0 / 240.0) * bv_track, 0.05));
    assert!(approx(bh_r[2], (160.0 / 320.0) * bh_track, 0.05));
    assert!(
        bv_r[1] + bv_r[3]
            <= both_r.origin.y.0 + both_r.size.height.0 - EDGE_INSET_PX - CORNER_CLEARANCE_PX
                + 0.05
    );
    assert!(
        bh_r[0] + bh_r[2]
            <= both_r.origin.x.0 + both_r.size.width.0 - EDGE_INSET_PX - CORNER_CLEARANCE_PX + 0.05
    );

    let alt_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        ..ThemeConfig::default()
    });
    move_ptr(
        &mut app,
        win,
        both_r.origin.x.0 + both_r.size.width.0 - 4.0,
        both_r.origin.y.0 + 20.0,
    );
    app.step_window(win, 160.0).expect("both hover expand");
    assert!(bv.is_expanded());
    {
        let w = app.window_mut(win).unwrap();
        sa_both.sync_theme(w, &alt_theme);
        sa_horiz.sync_theme(w, &alt_theme);
        outer_sa.sync_theme(w, &alt_theme);
        let _ = sa_both.clone();
    }
    move_ptr(&mut app, win, 2.0, 2.0);
    app.step_window(win, 160.0).expect("both hover collapse");

    let nested_sb = nested_sa.vertical_scrollbar().unwrap().clone();
    let nested_y0 = app
        .window(win)
        .unwrap()
        .node_motion(nested_sb.thumb())
        .rect_override()
        .unwrap()[1];
    let outer_r = app.window(win).unwrap().node_screen_rect(outer_sa.outer());
    scroll_at(
        &mut app,
        win,
        outer_r.origin.x.0 + 10.0,
        outer_r.origin.y.0 + outer_r.size.height.0 - 10.0,
        0.0,
        40.0,
    );
    app.step_window(win, 16.0).expect("outer scroll");
    let nested_y1 = app
        .window(win)
        .unwrap()
        .node_motion(nested_sb.thumb())
        .rect_override()
        .unwrap()[1];
    assert!(nested_y1 < nested_y0 - 20.0);

    {
        let w = app.window_mut(win).unwrap();
        let _ = w.set_layout_style(
            sa_horiz.outer(),
            LayoutStyle::default().size(px(200.0), px(90.0)),
        );
    }
    app.step_window(win, 16.0).expect("host resize");
    let resized_r = app.window(win).unwrap().node_screen_rect(sa_horiz.outer());
    assert!(approx(resized_r.size.width.0, 200.0, 0.5));

    let rh_rect = app.window(win).unwrap().node_screen_rect(rev_h_host);
    let rh_track = rh_rect.size.width.0 - EDGE_INSET_PX * 2.0 - CORNER_CLEARANCE_PX;
    let rh_len = (200.0 / 500.0) * rh_track;
    let rh_thumb = app
        .window(win)
        .unwrap()
        .node_motion(rev_h_sb.thumb())
        .rect_override()
        .unwrap();
    approx_rect(
        rh_thumb,
        [
            rh_rect.origin.x.0 + EDGE_INSET_PX + (rh_track - rh_len),
            rh_rect.origin.y.0 + rh_rect.size.height.0 - EDGE_INSET_PX - THUMB_REST_THICKNESS_PX,
            rh_len,
            THUMB_REST_THICKNESS_PX,
        ],
        0.05,
    );
    let rh_hit = app
        .window(win)
        .unwrap()
        .node_motion(rev_h_sb.hit_target())
        .rect_override()
        .unwrap();
    let rh_x = rh_hit[0] + rh_hit[2] * 0.5;
    let rh_y = rh_hit[1] + rh_hit[3] * 0.5;
    down_ptr(&mut app, win, rh_x, rh_y, PointerButton::Primary);
    move_ptr(&mut app, win, rh_x - 30.0, rh_y);
    up_ptr(&mut app, win, rh_x - 30.0, rh_y, PointerButton::Primary);
    assert!(rev_h_offs.borrow().last().copied().unwrap_or(0.0) > 20.0);

    let rv_rect = app.window(win).unwrap().node_screen_rect(rev_v_host);
    let rv_track = rv_rect.size.height.0 - EDGE_INSET_PX * 2.0;
    let rv_len = (140.0 / 420.0) * rv_track;
    let rv_thumb = app
        .window(win)
        .unwrap()
        .node_motion(rev_v_sb.thumb())
        .rect_override()
        .unwrap();
    approx_rect(
        rv_thumb,
        [
            rv_rect.origin.x.0 + rv_rect.size.width.0 - EDGE_INSET_PX - THUMB_REST_THICKNESS_PX,
            rv_rect.origin.y.0 + EDGE_INSET_PX + (rv_track - rv_len),
            THUMB_REST_THICKNESS_PX,
            rv_len,
        ],
        0.05,
    );
    let rv_hit = app
        .window(win)
        .unwrap()
        .node_motion(rev_v_sb.hit_target())
        .rect_override()
        .unwrap();
    let rv_x = rv_hit[0] + rv_hit[2] * 0.5;
    let rv_y = rv_hit[1] + rv_hit[3] * 0.5;
    down_ptr(&mut app, win, rv_x, rv_y, PointerButton::Primary);
    move_ptr(&mut app, win, rv_x, rv_y - 25.0);
    up_ptr(&mut app, win, rv_x, rv_y - 25.0, PointerButton::Primary);
    assert!(rev_v_offs.borrow().last().copied().unwrap_or(0.0) > 20.0);
}

#[test]
fn virtual_list_data_grid_unbroken_drag_and_zero_gutter_surfaces() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-vl-dg-gutters",
            LogicalSize::new(px(820.0), px(520.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let vl_scroll_to = Rc::new(Cell::new(0.0f32));
    let dg_scroll_to = Rc::new(Cell::new(0.0f32));
    let vl_cb = Rc::clone(&vl_scroll_to);
    let dg_cb = Rc::clone(&dg_scroll_to);

    let (vl_h, dg_h, vl_none, dg_none, depth_row, mut sel, mut combo) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
        );
        let row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );

        let vl_box = ctx.mount_box(
            row,
            LayoutStyle::default().size(px(220.0), px(120.0)),
            VisualStyle::default(),
        );
        let vl_h = VirtualList::new("persistent-vl")
            .separators(true)
            .empty_title("No Rows")
            .mount(
                &mut ctx,
                vl_box,
                None,
                Some(Rc::new(RefCell::new(move |off| vl_cb.set(off)))),
            );
        let empty_vl = VirtualListModel::uniform(0, px(24.0), px(120.0));
        vl_h.sync_rows(&mut ctx, &empty_vl, |_, _, _| {});
        assert!(!vl_h.scrollbar().is_visible());

        let dg_box = ctx.mount_box(
            row,
            LayoutStyle::default().size(px(260.0), px(160.0)),
            VisualStyle::default(),
        );
        let cols = vec![
            GridColumn::new("sym", "Symbol", 1.0),
            GridColumn::new("px", "Price", 1.0).numeric(),
        ];
        let dg_h = DataGrid::new(cols.clone())
            .on_scroll_to(Some(Rc::new(RefCell::new(move |off| dg_cb.set(off)))))
            .mount(&mut ctx, dg_box);

        let depth_box = ctx.mount_box(
            row,
            LayoutStyle::default().width(px(200.0)),
            VisualStyle::default(),
        );
        let depth_row = DepthRow::new("64200.0", "1.25", "12.5", 0.5, DepthSide::Bid)
            .mount(&mut ctx, depth_box);

        let sel_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let opts: Vec<SelectOption> = (0..18)
            .map(|i| SelectOption::new(format!("o{i}"), format!("Option {i:02}")).meta("PERP"))
            .collect();
        let sel = Select::new(opts.clone(), Some(0))
            .width(px(200.0))
            .max_popup_height(px(150.0))
            .animate_enter(false)
            .mount(&mut ctx, sel_row);
        let combo = Combobox::new(opts, Some(0))
            .width(px(200.0))
            .max_popup_height(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, sel_row);

        let vl_none_box = ctx.mount_box(
            sel_row,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        );
        let vl_none = VirtualList::new("vl-none").mount(&mut ctx, vl_none_box, None, None);

        let dg_none_box = ctx.mount_box(
            sel_row,
            LayoutStyle::default().size(px(140.0), px(120.0)),
            VisualStyle::default(),
        );
        let dg_none = DataGrid::new(cols).mount(&mut ctx, dg_none_box);

        (vl_h, dg_h, vl_none, dg_none, depth_row, sel, combo)
    };

    let mut vl_model = VirtualListModel::uniform(30, px(24.0), px(120.0));
    let mut dg_model = DataGridModel::uniform(30, px(28.0), px(135.0));
    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        vl_h.sync_rows(&mut ctx, &vl_model, |ctx, slot, idx| {
            ctx.mount_text(
                slot,
                SmolStr::new(format!("vl {idx}")),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });
        vl_none.sync_rows(&mut ctx, &vl_model, |_, _, _| {});
        dg_h.sync_rows(
            &mut ctx,
            &dg_model,
            |_| DataGridRowKind::Cells,
            |ctx, cell, r, _, col| {
                ctx.mount_text(
                    cell,
                    SmolStr::new(format!("{}-{r}", col.id)),
                    TextRole::Body,
                    ctx.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
            },
        );
        dg_none.sync_rows(
            &mut ctx,
            &dg_model,
            |_| DataGridRowKind::Cells,
            |_, _, _, _, _| {},
        );
    }

    app.step_window(win, 16.0).expect("layout");

    {
        let w = app.window(win).unwrap();
        let body_r = w.node_screen_rect(dg_h.body_host());
        let dg_root_r = w.node_screen_rect(dg_h.root());
        let dg_thumb_r = w
            .node_motion(dg_h.scrollbar().thumb())
            .rect_override()
            .unwrap();
        assert!(body_r.origin.y.0 > dg_root_r.origin.y.0 + 20.0);
        assert!(dg_thumb_r[1] >= body_r.origin.y.0 + EDGE_INSET_PX - 0.05);
    }

    let vl_hit = app
        .window(win)
        .unwrap()
        .node_motion(vl_h.scrollbar().hit_target())
        .rect_override()
        .unwrap();
    let vx = vl_hit[0] + vl_hit[2] * 0.5;
    let vy = vl_hit[1] + vl_hit[3] * 0.5;
    down_ptr(&mut app, win, vx, vy, PointerButton::Primary);
    assert!(vl_h.scrollbar().is_dragging());
    move_ptr(&mut app, win, vx, vy + 20.0);
    let first_vl_off = vl_scroll_to.get();
    assert!(first_vl_off > 20.0);
    vl_model.scroll_y = px(first_vl_off);
    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        vl_h.sync_rows(&mut ctx, &vl_model, |ctx, slot, idx| {
            ctx.mount_text(
                slot,
                SmolStr::new(format!("vl {idx}")),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });
    }
    assert!(vl_h.scrollbar().is_dragging());
    assert_eq!(
        app.window(win).unwrap().pointer_capture(),
        Some(vl_h.scrollbar().hit_target())
    );
    move_ptr(&mut app, win, vx, vy + 45.0);
    assert!(vl_scroll_to.get() > first_vl_off + 20.0);
    up_ptr(&mut app, win, vx, vy + 45.0, PointerButton::Primary);
    assert!(!vl_h.scrollbar().is_dragging());

    let dg_hit = app
        .window(win)
        .unwrap()
        .node_motion(dg_h.scrollbar().hit_target())
        .rect_override()
        .unwrap();
    let dx = dg_hit[0] + dg_hit[2] * 0.5;
    let dy = dg_hit[1] + dg_hit[3] * 0.5;
    down_ptr(&mut app, win, dx, dy, PointerButton::Primary);
    assert!(dg_h.scrollbar().is_dragging());
    move_ptr(&mut app, win, dx, dy + 22.0);
    let first_dg_off = dg_scroll_to.get();
    assert!(first_dg_off > 20.0);
    dg_model.scroll_to(px(first_dg_off));
    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        dg_h.sync_rows(
            &mut ctx,
            &dg_model,
            |_| DataGridRowKind::Cells,
            |ctx, cell, r, _, col| {
                ctx.mount_text(
                    cell,
                    SmolStr::new(format!("{}-{r}", col.id)),
                    TextRole::Body,
                    ctx.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
            },
        );
    }
    assert!(dg_h.scrollbar().is_dragging());
    assert_eq!(
        app.window(win).unwrap().pointer_capture(),
        Some(dg_h.scrollbar().hit_target())
    );
    move_ptr(&mut app, win, dx, dy + 44.0);
    assert!(dg_scroll_to.get() > first_dg_off + 20.0);
    up_ptr(&mut app, win, dx, dy + 44.0, PointerButton::Primary);
    assert!(!dg_h.scrollbar().is_dragging());

    for sb in [vl_none.scrollbar(), dg_none.scrollbar()] {
        let hit = app
            .window(win)
            .unwrap()
            .node_motion(sb.hit_target())
            .rect_override()
            .unwrap();
        let hx = hit[0] + hit[2] * 0.5;
        let hy = hit[1] + hit[3] * 0.5;
        down_ptr(&mut app, win, hx, hy, PointerButton::Primary);
        move_ptr(&mut app, win, hx, hy + 20.0);
        up_ptr(&mut app, win, hx, hy + 20.0, PointerButton::Primary);
    }

    let alt_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        ..ThemeConfig::default()
    });
    {
        let w = app.window_mut(win).unwrap();
        vl_h.sync_theme(w, &alt_theme);
        dg_h.sync_theme(w, &alt_theme);
        let _ = (
            vl_h.clone(),
            dg_h.clone(),
            vl_h.root(),
            dg_h.root(),
            dg_h.body_host(),
        );
    }

    {
        let w = app.window(win).unwrap();
        let dr_r = w.node_screen_rect(depth_row);
        let kids = w.children(depth_row);
        let first_text = w.node_screen_rect(kids[1]);
        let last_text = w.node_screen_rect(*kids.last().unwrap());
        let left_pad = first_text.origin.x.0 - dr_r.origin.x.0;
        let right_pad =
            (dr_r.origin.x.0 + dr_r.size.width.0) - (last_text.origin.x.0 + last_text.size.width.0);
        assert!(approx(left_pad, 8.0, 0.5));
        assert!(approx(right_pad, 8.0, 0.5));
    }

    {
        let w = app.window_mut(win).unwrap();
        assert!(sel.open(w, false));
    }
    app.step_window(win, 16.0).expect("select open");
    {
        let w = app.window(win).unwrap();
        let panel = w.top_popup_root().unwrap();
        let (_, vp, thumb) = find_scroll_area_thumb(w, panel);
        let tr = w.node_motion(thumb).rect_override().unwrap();
        assert_eq!(tr[2], THUMB_REST_THICKNESS_PX);
        assert_eq!(w.node_motion(thumb).opacity, Some(REST_OPACITY));
        let vp_r = w.node_screen_rect(vp);
        let col = w.first_child(vp).unwrap();
        assert!(approx(
            w.node_screen_rect(col).size.width.0,
            vp_r.size.width.0,
            0.5
        ));
        let r0 = w.node_screen_rect(w.first_child(col).unwrap());
        assert!(approx(
            r0.origin.x.0 + r0.size.width.0,
            vp_r.origin.x.0 + vp_r.size.width.0,
            0.5
        ));
    }
    app.key_tap(win, ui::event::KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close select");

    {
        let w = app.window_mut(win).unwrap();
        assert!(combo.open(w, false));
    }
    app.step_window(win, 16.0).expect("combo open");
    {
        let w = app.window(win).unwrap();
        let panel = w.top_popup_root().unwrap();
        let (_, vp, thumb) = find_scroll_area_thumb(w, panel);
        let tr = w.node_motion(thumb).rect_override().unwrap();
        assert_eq!(tr[2], THUMB_REST_THICKNESS_PX);
        let vp_r = w.node_screen_rect(vp);
        let col = w.first_child(vp).unwrap();
        assert!(approx(
            w.node_screen_rect(col).size.width.0,
            vp_r.size.width.0,
            0.5
        ));
    }
    app.type_text(win, "17");
    app.step_window(win, 16.0).expect("combo filtered");
    {
        let w = app.window(win).unwrap();
        let panel = w.top_popup_root().unwrap();
        let (_, _, thumb) = find_scroll_area_thumb(w, panel);
        assert_eq!(w.node_motion(thumb).rect_override(), Some([0.0; 4]));
        assert_eq!(w.node_motion(thumb).opacity, Some(0.0));
    }
}

#[test]
fn hitbox_motion_sync_transforms_and_window_set_motion_rect() {
    assert_eq!(ScrollbarAxis::Vertical, ScrollbarAxis::Vertical);
    assert_ne!(ScrollbarAxis::Vertical, ScrollbarAxis::Horizontal);
    let axis_copy = ScrollbarAxis::Horizontal;
    let axis_clone = axis_copy;
    assert_eq!(format!("{axis_clone:?}"), "Horizontal");
    assert_eq!(
        MotionRefresh::default(),
        MotionRefresh {
            changed: false,
            affine_changed: false,
            hitbox_changed: false,
            damage: None,
        }
    );

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-hitbox-tree-app",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (tf_node, flip_node, dead_node) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
        let tf_node = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(20.0), px(20.0)),
            VisualStyle::default().with_background(ctx.theme.palette.accent),
        );
        ctx.window
            .set_motion_scalar(tf_node, PropertyKind::TranslateX, 30.0);
        ctx.window
            .set_motion_rect(tf_node, [10.0, 10.0, 40.0, 30.0]);

        let flip_node = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(150.0), px(150.0))
                .size(px(30.0), px(30.0)),
            VisualStyle::default().with_background(ctx.theme.palette.info),
        );
        ctx.window
            .set_motion_rect(flip_node, [10.0, 100.0, 50.0, 30.0]);

        let dead_node = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        );
        ctx.window.remove_node(dead_node);
        (tf_node, flip_node, dead_node)
    };

    assert!(
        !app.window_mut(win)
            .unwrap()
            .set_motion_rect(dead_node, [0.0; 4])
    );

    app.step_window(win, 16.0).expect("initial paint");
    {
        let w = app.window(win).unwrap();
        assert_eq!(
            w.hit_test(LogicalPoint::new(px(55.0), px(25.0))),
            Some(tf_node)
        );
        assert_ne!(
            w.hit_test(LogicalPoint::new(px(15.0), px(25.0))),
            Some(tf_node)
        );
        assert_eq!(
            w.hit_test(LogicalPoint::new(px(35.0), px(115.0))),
            Some(flip_node)
        );
    }

    assert!(
        app.window_mut(win)
            .unwrap()
            .set_motion_rect(tf_node, [40.0, 60.0, 50.0, 25.0])
    );
    assert!(
        !app.window_mut(win)
            .unwrap()
            .set_motion_rect(tf_node, [40.0, 60.0, 50.0, 25.0])
    );
    app.window_mut(win).unwrap().animate_scalar(
        Some(tf_node),
        PropertyKind::RectX,
        40.0,
        80.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(
        app.window_mut(win)
            .unwrap()
            .set_motion_rect(tf_node, [40.0, 60.0, 50.0, 25.0])
    );
    {
        let w = app.window(win).unwrap();
        assert_eq!(
            w.hit_test(LogicalPoint::new(px(95.0), px(72.0))),
            Some(tf_node)
        );
        assert_ne!(
            w.hit_test(LogicalPoint::new(px(55.0), px(25.0))),
            Some(tf_node)
        );
    }

    assert!(
        app.window_mut(win)
            .unwrap()
            .clear_motion_property(flip_node, PropertyKind::RectX)
    );
    let flip_step = app
        .step_window(win, 16.0)
        .expect("motion only flip true->false");
    assert!(flip_step.motion_only_update);
    {
        let w = app.window(win).unwrap();
        assert_ne!(
            w.hit_test(LogicalPoint::new(px(35.0), px(115.0))),
            Some(flip_node)
        );
        assert_eq!(
            w.hit_test(LogicalPoint::new(px(165.0), px(165.0))),
            Some(flip_node)
        );
    }

    assert!(
        app.window_mut(win)
            .unwrap()
            .set_motion_scalar(flip_node, PropertyKind::RectX, 10.0)
    );
    let flip_back = app
        .step_window(win, 16.0)
        .expect("motion only flip false->true");
    assert!(flip_back.motion_only_update);
    assert_eq!(
        app.window(win)
            .unwrap()
            .hit_test(LogicalPoint::new(px(35.0), px(115.0))),
        Some(flip_node)
    );

    app.window_mut(win).unwrap().remove_node(flip_node);
    assert_ne!(
        app.window(win)
            .unwrap()
            .hit_test(LogicalPoint::new(px(35.0), px(115.0))),
        Some(flip_node)
    );

    let mut hb_list = HitboxList::default();
    hb_list.push(Hitbox {
        node: tf_node,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(0.4), px(20.0)),
        base_local_rect: LogicalRect::new(px(0.0), px(0.0), px(0.4), px(20.0)),
        has_rect_override: true,
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(0.4), px(20.0)),
        world_transform: Affine2D::IDENTITY,
        corner_radii: CornerRadii::ZERO,
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    hb_list.push(Hitbox {
        node: tf_node,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(20.0), px(0.4)),
        base_local_rect: LogicalRect::new(px(0.0), px(0.0), px(20.0), px(0.4)),
        has_rect_override: false,
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(20.0), px(0.4)),
        world_transform: Affine2D::IDENTITY,
        corner_radii: CornerRadii::ZERO,
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    assert!(
        hb_list
            .hit_test(LogicalPoint::new(px(0.2), px(0.2)))
            .is_none()
    );
    let empty_motion = MotionTable::new();
    hb_list.sync_motion(&empty_motion, 1.0);
    hb_list.clear();
}

#[test]
fn boundary_thresholds_subpixel_filters_and_short_tracks() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-boundaries",
            LogicalSize::new(px(500.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (host_v, sb_v, host_corner, sb_corner, host_tiny, sb_tiny, host_micro, sb_micro) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(10.0), px(0.0)),
        );
        let host_v = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(100.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_v = OverlayScrollbar::vertical().mount(&mut ctx, host_v, |_| {});

        let host_corner = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(100.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_corner = OverlayScrollbar::vertical()
            .corner_clearance(CORNER_CLEARANCE_PX)
            .mount(&mut ctx, host_corner, |_| {});

        let host_tiny = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(36.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_tiny = OverlayScrollbar::vertical().mount(&mut ctx, host_tiny, |_| {});

        let host_micro = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(4.1))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_micro = OverlayScrollbar::vertical().mount(&mut ctx, host_micro, |_| {});
        (
            host_v,
            sb_v,
            host_corner,
            sb_corner,
            host_tiny,
            sb_tiny,
            host_micro,
            sb_micro,
        )
    };

    {
        let w = app.window_mut(win).unwrap();
        sb_v.sync(w, 100.0, 500.0, 0.0);
        assert!(!sb_v.is_visible());
    }

    app.step_window(win, 16.0).expect("layout");

    {
        let w = app.window_mut(win).unwrap();
        sb_v.sync(w, 100.0, 100.5, 0.0);
        assert!(!sb_v.is_visible());

        sb_v.sync(w, 100.0, 100.51, 0.0);
        assert!(sb_v.is_visible());
        let tr = w.node_motion(sb_v.thumb()).rect_override().unwrap();
        let track = 100.0 - EDGE_INSET_PX * 2.0;
        assert!(approx(tr[3], (100.0 / 100.51) * track, 0.05));

        sb_v.sync(w, 100.0, 100.51, 0.51);
        let tr_end = w.node_motion(sb_v.thumb()).rect_override().unwrap();
        assert!(tr_end[1].is_finite() && tr_end[3].is_finite());

        sb_v.sync(w, 100.0, f32::NAN, 0.0);
        assert!(!sb_v.is_visible());
        sb_v.sync(w, f32::NAN, 500.0, 0.0);
        assert!(!sb_v.is_visible());

        sb_v.sync(w, EDGE_INSET_PX * 2.0, 200.0, 0.0);
        assert!(!sb_v.is_visible());

        sb_v.sync(w, EDGE_INSET_PX * 2.0 + 0.1, 200.0, 0.0);
        assert!(sb_v.is_visible());
        let min_tr = w.node_motion(sb_v.thumb()).rect_override().unwrap();
        assert!(approx(min_tr[3], REST_MIN_LEN_PX, 0.05));

        sb_micro.sync(w, EDGE_INSET_PX * 2.0 + 0.1, 200.0, 0.0);
        assert!(sb_micro.is_visible());
        let micro_tr = w.node_motion(sb_micro.thumb()).rect_override().unwrap();
        let micro_hit = w
            .node_motion(sb_micro.hit_target())
            .rect_override()
            .unwrap();
        assert!(approx(micro_tr[3], 1.0, 0.05));
        assert!(approx(micro_hit[3], 1.0, 0.05));

        sb_corner.sync(w, EDGE_INSET_PX * 2.0 + CORNER_CLEARANCE_PX, 200.0, 0.0);
        assert!(!sb_corner.is_visible());

        sb_corner.sync(
            w,
            EDGE_INSET_PX * 2.0 + CORNER_CLEARANCE_PX + 0.1,
            200.0,
            0.0,
        );
        assert!(sb_corner.is_visible());

        sb_tiny.sync(w, 36.0, 400.0, 0.0);
        assert!(sb_tiny.is_visible());
        let tiny_hit = w.node_motion(sb_tiny.hit_target()).rect_override().unwrap();
        assert!(approx(tiny_hit[3], EXPANDED_MIN_LEN_PX, 0.05));

        sb_v.sync(w, 100.0, 5000.0, 0.0);
    }
    app.step_window(win, 16.0).expect("settle");

    {
        let w = app.window_mut(win).unwrap();
        sb_v.sync(w, 100.04, 5000.04, 0.04);
    }
    let noop_frame = app.step_window(win, 16.0).expect("sub-0.05 noop");
    assert!(noop_frame.idle && !noop_frame.did_render);

    {
        let w = app.window_mut(win).unwrap();
        sb_v.sync(w, 100.0, 5005.0, 0.0);
    }
    let sub_thumb_frame = app.step_window(win, 16.0).expect("sub-0.1 thumb noop");
    assert!(sub_thumb_frame.idle && !sub_thumb_frame.did_render);

    {
        let w = app.window_mut(win).unwrap();
        sb_v.sync(w, 100.0, 5000.0, 0.0);
        sb_v.sync(w, 100.0, 5000.0, 0.04);
        sb_v.sync(w, 100.0, 5000.0, 0.08);
        sb_v.sync(w, 100.0, 5000.0, 0.12);
    }
    let cum_frame = app.step_window(win, 16.0).expect("cumulative pass");
    assert!(cum_frame.idle);

    {
        let w = app.window_mut(win).unwrap();
        sb_v.sync(w, 100.0, 500.0, 0.0);
        assert_eq!(w.node_motion(sb_v.thumb()).opacity, Some(REST_OPACITY));
        sb_v.sync(w, 100.0, 600.0, 0.0);
        assert_eq!(w.node_motion(sb_v.thumb()).opacity, Some(REST_OPACITY));
    }

    let _ = (host_v, host_corner, host_tiny, host_micro);
}

#[test]
fn rapid_midflight_transitions_dpi_scale_differential_drag_and_click_through() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sb-adversarial-probes",
            LogicalSize::new(px(700.0), px(460.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let btn_clicks = Rc::new(Cell::new(0u32));
    let drag_v_norm = Rc::new(Cell::new(0.0f32));
    let drag_v_rev = Rc::new(Cell::new(0.0f32));
    let drag_h_norm = Rc::new(Cell::new(0.0f32));
    let drag_h_rev = Rc::new(Cell::new(0.0f32));

    let dv_n = Rc::clone(&drag_v_norm);
    let dv_r = Rc::clone(&drag_v_rev);
    let dh_n = Rc::clone(&drag_h_norm);
    let dh_r = Rc::clone(&drag_h_rev);
    let bc = Rc::clone(&btn_clicks);

    let (
        host_click,
        sb_click,
        host_v_norm,
        sb_v_norm,
        host_v_rev,
        sb_v_rev,
        host_h_norm,
        sb_h_norm,
        host_h_rev,
        sb_h_rev,
    ) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(12.0)),
        );
        let row1 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let host_click = ctx.mount_box(
            row1,
            LayoutStyle::default()
                .size(px(160.0), px(160.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        mount_clickable_box(
            &mut ctx,
            host_click,
            LayoutStyle::default().fill(),
            move || bc.set(bc.get() + 1),
        );
        let sb_click = OverlayScrollbar::vertical().mount(&mut ctx, host_click, |_| {});

        let host_v_norm = ctx.mount_box(
            row1,
            LayoutStyle::default()
                .size(px(120.0), px(160.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_v_norm = OverlayScrollbar::vertical().mount(&mut ctx, host_v_norm, move |off| {
            dv_n.set(off);
        });

        let host_v_rev = ctx.mount_box(
            row1,
            LayoutStyle::default()
                .size(px(120.0), px(160.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_v_rev =
            OverlayScrollbar::vertical()
                .reversed(true)
                .mount(&mut ctx, host_v_rev, move |off| {
                    dv_r.set(off);
                });

        let row2 = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let host_h_norm = ctx.mount_box(
            row2,
            LayoutStyle::default()
                .size(px(200.0), px(80.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_h_norm = OverlayScrollbar::horizontal().mount(&mut ctx, host_h_norm, move |off| {
            dh_n.set(off);
        });

        let host_h_rev = ctx.mount_box(
            row2,
            LayoutStyle::default()
                .size(px(200.0), px(80.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sb_h_rev =
            OverlayScrollbar::horizontal()
                .reversed(true)
                .mount(&mut ctx, host_h_rev, move |off| {
                    dh_r.set(off);
                });

        (
            host_click,
            sb_click,
            host_v_norm,
            sb_v_norm,
            host_v_rev,
            sb_v_rev,
            host_h_norm,
            sb_h_norm,
            host_h_rev,
            sb_h_rev,
        )
    };

    app.step_window(win, 16.0).expect("layout");
    {
        let w = app.window_mut(win).unwrap();
        sb_click.sync(w, 160.0, 640.0, 0.0);
        sb_v_norm.sync(w, 160.0, 640.0, 0.0);
        sb_v_rev.sync(w, 160.0, 640.0, 0.0);
        sb_h_norm.sync(w, 200.0, 800.0, 0.0);
        sb_h_rev.sync(w, 200.0, 800.0, 0.0);
    }
    app.step_window(win, 16.0).expect("sync");

    let click_r = app.window(win).unwrap().node_screen_rect(host_click);
    let click_hit = app
        .window(win)
        .unwrap()
        .node_motion(sb_click.hit_target())
        .rect_override()
        .unwrap();
    let probe_x = click_r.origin.x.0 + click_r.size.width.0 - 5.0;
    let outside_y = click_hit[1] + click_hit[3] + 15.0;
    let inside_y = click_hit[1] + click_hit[3] * 0.5;

    let out_mv = move_ptr(&mut app, win, probe_x, outside_y);
    assert_ne!(out_mv.cursor, Cursor::Pointer);
    app.click(win, probe_x, outside_y);
    assert_eq!(btn_clicks.get(), 1);

    let in_mv = move_ptr(&mut app, win, probe_x, inside_y);
    assert_eq!(in_mv.cursor, Cursor::Pointer);
    app.click(win, probe_x, inside_y);
    assert_eq!(btn_clicks.get(), 1);

    app.inject_input(
        win,
        InputKind::PointerEnter {
            position: LogicalPoint::new(px(probe_x), px(inside_y)),
            modifiers: Modifiers::empty(),
        },
    );
    down_ptr(&mut app, win, probe_x, inside_y, PointerButton::Primary);
    assert!(sb_click.is_dragging());
    move_ptr(&mut app, win, click_r.origin.x.0 - 40.0, inside_y + 20.0);
    assert!(sb_click.is_dragging());
    {
        let w = app.window_mut(win).unwrap();
        sb_click.sync(w, 160.0, 120.0, 0.0);
    }
    assert!(!sb_click.is_visible());
    assert!(!sb_click.is_dragging());
    assert_eq!(app.window(win).unwrap().pointer_capture(), None);
    {
        let w = app.window_mut(win).unwrap();
        sb_click.sync(w, 160.0, 640.0, 0.0);
    }
    assert!(sb_click.is_visible());
    assert!(!sb_click.is_expanded());
    assert!(!sb_click.is_dragging());
    up_ptr(
        &mut app,
        win,
        click_r.origin.x.0 - 40.0,
        inside_y + 20.0,
        PointerButton::Primary,
    );
    assert!(!sb_click.is_dragging());

    let hit_after = app
        .window(win)
        .unwrap()
        .node_motion(sb_click.hit_target())
        .rect_override()
        .unwrap();
    let hx = hit_after[0] + hit_after[2] * 0.5;
    let hy = hit_after[1] + hit_after[3] * 0.5;
    down_ptr(&mut app, win, hx, hy, PointerButton::Primary);
    assert!(sb_click.is_dragging());
    app.inject_input(win, InputKind::PointerCancel);
    assert!(!sb_click.is_dragging());

    let vn_r = app.window(win).unwrap().node_screen_rect(host_v_norm);
    move_ptr(
        &mut app,
        win,
        vn_r.origin.x.0 + vn_r.size.width.0 - 4.0,
        vn_r.origin.y.0 + 20.0,
    );
    app.step_window(win, 60.0).expect("mid expand");
    assert!(sb_v_norm.is_expanded());
    let alt_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        ..ThemeConfig::default()
    });
    {
        let w = app.window_mut(win).unwrap();
        sb_v_norm.sync(w, 160.0, 640.0, 120.0);
        sb_v_norm.sync_theme(w, &alt_theme);
    }
    app.resize_window(
        win,
        LogicalSize::new(px(700.0), px(460.0)),
        ScaleFactor::new(2.0),
    );
    app.step_window(win, 16.0).expect("dpi 2x frame");
    app.step_window(win, 100.0).expect("expand settle at 2x");
    {
        let w = app.window(win).unwrap();
        let logical_thumb = w.node_motion(sb_v_norm.thumb()).rect_override().unwrap();
        let gpu_thumb = w.gpu_motion_slot(sb_v_norm.thumb()).rect_override;
        assert!(approx(logical_thumb[2], THUMB_EXPANDED_THICKNESS_PX, 0.05));
        assert!(approx(gpu_thumb[0], logical_thumb[0] * 2.0, 0.2));
        assert!(approx(gpu_thumb[1], logical_thumb[1] * 2.0, 0.2));
        assert!(approx(gpu_thumb[2], logical_thumb[2] * 2.0, 0.2));
        assert!(approx(gpu_thumb[3], logical_thumb[3] * 2.0, 0.2));
        let hit_r = w
            .node_motion(sb_v_norm.hit_target())
            .rect_override()
            .unwrap();
        assert_eq!(
            w.hit_test(LogicalPoint::new(
                px(hit_r[0] + hit_r[2] * 0.5),
                px(hit_r[1] + hit_r[3] * 0.5),
            )),
            Some(sb_v_norm.hit_target())
        );
    }
    app.resize_window(
        win,
        LogicalSize::new(px(700.0), px(460.0)),
        ScaleFactor::ONE,
    );
    app.step_window(win, 16.0).expect("restore 1x");

    let cases: Vec<(
        ui::controls::scrollbar::OverlayScrollbarHandle,
        ui::tree::NodeId,
        &Rc<Cell<f32>>,
        bool,
        bool,
        f32,
        f32,
    )> = vec![
        (
            sb_v_norm,
            host_v_norm,
            &drag_v_norm,
            false,
            false,
            160.0,
            640.0,
        ),
        (sb_v_rev, host_v_rev, &drag_v_rev, false, true, 160.0, 640.0),
        (
            sb_h_norm,
            host_h_norm,
            &drag_h_norm,
            true,
            false,
            200.0,
            800.0,
        ),
        (sb_h_rev, host_h_rev, &drag_h_rev, true, true, 200.0, 800.0),
    ];

    for (sb, host, out_cell, is_horiz, is_rev, vp_len, ct_len) in cases {
        {
            let w = app.window_mut(win).unwrap();
            sb.sync(w, vp_len, ct_len, 0.0);
        }
        let host_r = app.window(win).unwrap().node_screen_rect(host);
        let hit_r = app
            .window(win)
            .unwrap()
            .node_motion(sb.hit_target())
            .rect_override()
            .unwrap();
        let span = if is_horiz {
            host_r.size.width.0
        } else {
            host_r.size.height.0
        };
        let exp_len = if is_horiz { hit_r[2] } else { hit_r[3] };
        let track = (span - EDGE_INSET_PX * 2.0).max(1.0);
        let usable = (track - exp_len).max(1.0);
        let max_off = ct_len - vp_len;

        let sx = hit_r[0] + hit_r[2] * 0.5;
        let sy = hit_r[1] + hit_r[3] * 0.5;
        down_ptr(&mut app, win, sx, sy, PointerButton::Primary);

        let dir = if is_rev { -1.0 } else { 1.0 };
        for frac in [0.25f32, 0.5, 1.0, 1.5, -0.5] {
            let delta = dir * usable * frac;
            let (mx, my) = if is_horiz {
                (sx + delta, sy)
            } else {
                (sx, sy + delta)
            };
            move_ptr(&mut app, win, mx, my);
            let actual = out_cell.get();
            assert!(actual.is_finite());
            let expected = (frac * max_off).clamp(0.0, max_off);
            assert!(
                approx(actual, expected, 0.25),
                "drag mismatch (horiz={is_horiz}, rev={is_rev}, frac={frac}): got {actual}, expected {expected}"
            );
        }
        up_ptr(&mut app, win, sx, sy, PointerButton::Primary);
    }
}
