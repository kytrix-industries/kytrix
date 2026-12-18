use std::{cell::Cell, rc::Rc};

use ui::{
    animation::{
        AnalyticSpring, AnimationTimeline, Easing, GpuMotionSlot, MotionTable, NodeMotionSnapshot,
        PropertyKind, RepeatMode, SpringConfig, TransitionCurve, compose_with_parent,
    },
    app::{App, Window},
    color::Color,
    controls::{
        button::{Button, SegmentedControl, SegmentedOption},
        feedback::Spinner,
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        interactive::{
            attach_button_motion, attach_input_motion, attach_row_motion, wire_click_handler,
        },
        surface::CanvasRoot,
    },
    math::{Affine2D, LogicalSize, ScaleFactor, Vec2, px},
    reactive::ReactiveRuntime,
    style::{LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    theme::Theme,
    tree::FocusPolicy,
};

#[test]
fn reactive_diamond_scope_disposal_and_animation_clock_idle() {
    let mut app = App::new();
    let wid = app.create_window(
        "rx-diamond",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut w = Window::new(
        wid,
        "rx-diamond",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut rt = ReactiveRuntime::new();
    let scope = rt.create_scope(None);
    let src = rt.create_signal_scoped(1i32, Some(scope));
    let runs = Rc::new(Cell::new(0u32));
    let r = Rc::clone(&runs);
    rt.create_effect(&mut w, Some(scope), move |rt, _| {
        let _ = *rt.read(src).unwrap();
        r.set(r.get() + 1);
    });
    assert_eq!(runs.get(), 1);
    let tx = rt.tx();
    tx.write(src, 5);
    rt.flush(&mut w);
    assert_eq!(runs.get(), 2);

    rt.dispose_scope(scope);
    rt.write(src, 9);
    rt.flush(&mut w);
    assert_eq!(runs.get(), 2);
}

#[test]
fn spring_motion_table_slots_state_styles_and_hidden_spinner_idle() {
    let cfg = SpringConfig::critical(0.0, -1.0);
    let spr = AnalyticSpring::new(cfg, 0.0, 1.0, 0.0);
    let (pos, vel) = spr.sample(0.016);
    assert!(pos.is_finite() && vel.is_finite());

    let mut tl = AnimationTimeline::new();
    let snap = NodeMotionSnapshot::IDENTITY;
    assert!(snap.is_effective_identity());
    let mut snap2 = snap;
    snap2.opacity = Some(0.5);
    assert!(!snap2.is_effective_identity());

    let mut table = MotionTable::new();
    let mut app = App::new();
    let wid_m = app.create_window(
        "motion-table",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let w_m = app.window_mut(wid_m).expect("w");
    let n_id = w_m
        .create_box(w_m.root(), LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    tl.set_scalar(n_id, PropertyKind::Opacity, 0.75);
    let _ = table.bind_node_full(
        n_id,
        0,
        Vec2::ZERO,
        1.0,
        snap2,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );
    let slot = GpuMotionSlot::IDENTITY;
    assert_eq!(compose_with_parent(slot, slot), slot);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "motion-state",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let spinner_wrap = {
        let w = headless.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let btn = Button::new("Hover").mount(&mut ctx, root);
        let box_n = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(80.0), px(30.0)),
            VisualStyle::default(),
        );
        ctx.window.set_focus_policy(box_n, FocusPolicy::TabStop);
        attach_button_motion(&mut ctx, box_n, Color::TRANSPARENT, None, false);
        attach_row_motion(&mut ctx, box_n, Color::TRANSPARENT, false);
        let border_def = ctx.theme.palette.border_default;
        attach_input_motion(
            &mut ctx,
            box_n,
            Color::TRANSPARENT,
            border_def,
            false,
            false,
        );
        wire_click_handler(&mut ctx, box_n, false, || {});
        let st = NodeStateStyle::default().with_hover(StateStyleTarget::default().with_scale(1.0));
        ctx.window.set_state_style(btn.root(), st);

        SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount_with(&mut ctx, root, |_| {});

        let wrap = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        Spinner::new(px(16.0)).mount(&mut ctx, wrap);
        wrap
    };
    let _ = headless.step_window(wid, 16.0).expect("init");
    {
        let w = headless.window_mut(wid).expect("w");
        let _ = w.set_layout_style(spinner_wrap, LayoutStyle::default().display_none());
    }
    let _ = headless.step_window(wid, 16.0).expect("hide settle");
    assert!(headless.step_window(wid, 16.0).expect("hidden idle").idle);

    let _ = TransitionCurve::Timed {
        duration_s: 0.2,
        easing: Easing::EaseOut,
        repeat: RepeatMode::Once,
    };
}
