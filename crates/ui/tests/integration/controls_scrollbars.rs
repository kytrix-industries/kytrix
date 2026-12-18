use std::{cell::Cell, rc::Rc};

use ui::{
    controls::{
        navigation::ScrollArea,
        scrollbar::{OverlayScrollbar, WHEEL_HOLD_DELAY_S},
        virtual_list::{VirtualList, VirtualListModel},
    },
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{TextRole, Theme},
    tree::ScrollAxes,
};

#[test]
fn overlay_scrollbar_hover_expand_drag_wheel_pulse_and_axes_both() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "scrollbars",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::new(2.0),
        )
        .expect("win");
    let theme = Theme::dark();
    let (sa_both, sa_h, rev_sb, manual_sb) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
        );
        let sa_both = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(200.0), px(200.0)))
            .axes(ScrollAxes::Both)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_both.viewport(),
            LayoutStyle::default()
                .size(px(900.0), px(900.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let sa_h = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(160.0), px(80.0)))
            .axes(ScrollAxes::Horizontal)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa_h.viewport(),
            LayoutStyle::default()
                .size(px(600.0), px(80.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let rev_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(200.0), px(200.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let rev_sb = OverlayScrollbar::vertical()
            .reversed(true)
            .mount(&mut ctx, rev_host, |_| {});

        let host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(180.0), px(180.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let manual_sb = OverlayScrollbar::horizontal().mount(&mut ctx, host, |_| {});
        (sa_both, sa_h, rev_sb, manual_sb)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        manual_sb.sync(w, 180.0, 1200.0, 0.0);
        manual_sb.sync(w, 180.0, f32::NAN, 0.0);
        manual_sb.sync(w, 180.0, 100.5, 0.0);
        manual_sb.sync(w, 180.0, 100.51, 0.0);
        manual_sb.sync(w, 180.0, 90.0, 0.0);
        manual_sb.sync(w, 180.0, 1200.0, 50.0);
        manual_sb.sync_theme(w, &theme);
        rev_sb.sync(w, 200.0, 800.0, 100.0);
        sa_h.sync_theme(w, &theme);
        let _ = (
            manual_sb.thumb(),
            manual_sb.is_visible(),
            manual_sb.is_expanded(),
            manual_sb.is_dragging(),
        );
    }
    let _ = app.step_window(wid, 16.0).expect("threshold syncs");

    let host_r = app
        .window(wid)
        .expect("w")
        .node_rect(sa_both.outer())
        .expect("hr");
    app.inject_input(
        wid,
        InputKind::Scroll {
            position: LogicalPoint::new(px(host_r.origin.x.0 + 30.0), px(host_r.origin.y.0 + 30.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(40.0), px(90.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    for dt in [16.0, WHEEL_HOLD_DELAY_S * 1000.0 + 20.0, 120.0, 200.0] {
        let out = app.step_window(wid, dt).expect("wheel");
        assert!(!out.did_layout);
    }

    let sb_v = sa_both.vertical_scrollbar().expect("v sb").clone();
    let hit_r = app
        .window(wid)
        .expect("w")
        .node_motion(sb_v.hit_target())
        .rect_override()
        .expect("hit rect");
    let hx = hit_r[0] + hit_r[2] * 0.5;
    let hy = hit_r[1] + hit_r[3] * 0.5;

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hx), px(hy)),
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..8 {
        let _ = app.step_window(wid, 20.0).expect("hover");
    }

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("down");
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hx + 24.0), px(hy + 45.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("drag");
    app.inject_input(wid, InputKind::PointerCancel);
    let _ = app.step_window(wid, 16.0).expect("cancel");

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("up");
    assert!(sa_both.horizontal_scrollbar().is_some());
}

#[test]
fn virtual_list_named_scroll_empty_state_callbacks_and_shift_wheel() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "virtual-list",
            LogicalSize::new(px(400.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let scrolled = Rc::new(Cell::new(0u32));
    let (vl, vl_empty) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let sc = Rc::clone(&scrolled);
        let vl = VirtualList::new("items").separators(false).mount(
            &mut ctx,
            root,
            Some(Rc::new(std::cell::RefCell::new(move |_| {
                sc.set(sc.get() + 1)
            }))),
            Some(Rc::new(std::cell::RefCell::new(|_| {}))),
        );
        let mut model = VirtualListModel::uniform(500, px(28.0), px(240.0));
        model.scroll_by(f32::NAN);
        let (range, _rows) = vl.sync_rows(&mut ctx, &model, |ctx, row_box, idx| {
            ctx.mount_text(
                row_box,
                format!("Row {idx}"),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });
        assert!(!range.is_empty());

        let vl_empty = VirtualList::default()
            .empty_title("No rows")
            .mount(&mut ctx, root, None, None);
        let empty_model = VirtualListModel::uniform(0, px(28.0), px(120.0));
        let (er, _) = vl_empty.sync_rows(&mut ctx, &empty_model, |_, _, _| {});
        assert!(er.is_empty());
        vl.sync_theme(ctx.window, &ctx.theme.clone());
        (vl, vl_empty)
    };
    let _ = app.step_window(wid, 16.0).expect("step");
    let vlr = app
        .window(wid)
        .expect("w")
        .node_rect(vl.root())
        .expect("vlr");
    app.scroll(wid, vlr.center().x.0, vlr.center().y.0, 0.0, 40.0);
    let _ = app.step_window(wid, 16.0).expect("scroll");
    let _ = (vl.scrollbar(), vl_empty.root());
}
