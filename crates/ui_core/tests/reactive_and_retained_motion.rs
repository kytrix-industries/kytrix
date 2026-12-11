use std::{cell::Cell, rc::Rc, sync::Arc};

use smol_str::SmolStr;
use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeKind,
};

#[test]
fn reactive_signal_effect_graph_diamond_branch_tx_and_scope_disposal() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "reactive-graph",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let (a, b, cond, label_sig, host_node, scope) = {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        let root = w.tree.root();
        let host = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Rc::new(LayoutStyle::default()),
                VisualStyle::default_arc(),
            )
            .expect("host");
        let sc = rt.create_scope(None);
        w.bind_scope(host, sc);
        let a = rt.create_signal_scoped(1usize, Some(sc));
        let b = rt.create_signal_scoped(10usize, Some(sc));
        let cond = rt.create_signal_scoped(true, Some(sc));
        let label_sig = rt.create_signal_scoped(SmolStr::new_static("init"), Some(sc));
        (a, b, cond, label_sig, host, sc)
    };

    let diamond_runs = Rc::new(Cell::new(0u32));
    let diamond_sum = Rc::new(Cell::new(0usize));
    let branch_runs = Rc::new(Cell::new(0u32));
    let branch_val = Rc::new(Cell::new(0usize));

    let eff_diamond = {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        let runs = Rc::clone(&diamond_runs);
        let sum = Rc::clone(&diamond_sum);
        rt.create_effect(w, Some(scope), move |rt, _| {
            let va = *rt.read(a).expect("a");
            let va_dup = *rt.read(a).expect("a dup");
            let vb = *rt.read(b).expect("b");
            assert_eq!(va, va_dup);
            runs.set(runs.get() + 1);
            sum.set(va + vb);
        })
    };

    let eff_branch = {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        let runs = Rc::clone(&branch_runs);
        let out = Rc::clone(&branch_val);
        rt.create_effect(w, Some(scope), move |rt, _| {
            let use_a = *rt.read(cond).expect("cond");
            let v = if use_a {
                *rt.read(a).expect("a")
            } else {
                *rt.read(b).expect("b")
            };
            runs.set(runs.get() + 1);
            out.set(v);
        })
    };

    assert_eq!(diamond_runs.get(), 1);
    assert_eq!(diamond_sum.get(), 11);
    assert_eq!(branch_runs.get(), 1);
    assert_eq!(branch_val.get(), 1);
    assert_eq!(headless.app.reactive.live_link_count(), 4);

    {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        rt.batch_flush(w, |rt| {
            rt.write(a, 5);
            rt.write(b, 20);
        });
    }
    assert_eq!(diamond_runs.get(), 2);
    assert_eq!(diamond_sum.get(), 25);
    assert_eq!(branch_runs.get(), 2);
    assert_eq!(branch_val.get(), 5);

    {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        rt.write(cond, false);
        rt.flush(w);
    }
    assert_eq!(branch_runs.get(), 3);
    assert_eq!(branch_val.get(), 20);
    assert_eq!(headless.app.reactive.live_link_count(), 4);

    {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        rt.write(a, 7);
        rt.flush(w);
    }
    assert_eq!(diamond_runs.get(), 3);
    assert_eq!(diamond_sum.get(), 27);
    assert_eq!(branch_runs.get(), 3);

    let tx = headless.app.reactive.tx();
    tx.write(b, 30);
    tx.write(label_sig, SmolStr::new_static("updated"));
    assert!(headless.app.window_needs_work(win));
    headless.app.flush_reactive(win);
    assert_eq!(diamond_runs.get(), 4);
    assert_eq!(diamond_sum.get(), 37);
    assert_eq!(branch_runs.get(), 4);
    assert_eq!(branch_val.get(), 30);
    assert_eq!(
        headless
            .app
            .reactive
            .read_untracked(label_sig)
            .map(SmolStr::as_str),
        Some("updated")
    );

    headless
        .window_mut(win)
        .expect("win")
        .remove_node(host_node);
    headless.app.flush_reactive(win);
    assert!(!headless.app.reactive.is_scope_alive(scope));
    assert!(!headless.app.reactive.is_effect_alive(eff_diamond));
    assert!(!headless.app.reactive.is_effect_alive(eff_branch));
    assert_eq!(headless.app.reactive.live_link_count(), 0);
}

#[test]
fn animation_clock_sync_after_idle_prevents_swallowed_transitions() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "clock-sync",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let node = {
        let w = headless.window_mut(win).expect("win");
        let root = w.tree.root();
        w.tree
            .create_node(
                root,
                NodeKind::Box,
                Rc::new(LayoutStyle::default().size(px(40.0), px(40.0))),
                Arc::new(VisualStyle::default()),
            )
            .expect("node")
    };

    headless.step_window(win, 16.0).expect("initial");

    {
        let w = headless.window_mut(win).expect("win");
        w.set_clock(0.516);
        w.timeline.start_scalar(
            Some(node),
            PropertyKind::TranslateX,
            0.0,
            100.0,
            TransitionCurve::Timed {
                duration_s: 0.11,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }

    let out = headless.step_window(win, 516.0).expect("post-idle frame");
    assert!(!out.idle);
    let w = headless.window(win).expect("win");
    assert!(w.timeline.has_active_for(node));
    let cur_x = w.timeline.node_motion(node).translate.x;
    assert!(
        cur_x > 1.0 && cur_x < 30.0,
        "synced clock must play early transition frame instead of snapping to 100.0, got {cur_x}"
    );
}

#[test]
fn hidden_phase_locked_animation_zero_idle_wakeup_and_continuous_resume() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "hidden-spinner",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let (pane, spinner) = {
        let w = headless.window_mut(win).expect("win");
        let root = w.tree.root();
        let pane = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Rc::new(LayoutStyle::default().size(px(60.0), px(60.0))),
                VisualStyle::default_arc(),
            )
            .expect("pane");
        let sp = w
            .tree
            .create_node(
                pane,
                NodeKind::Box,
                Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
                VisualStyle::default_arc(),
            )
            .expect("sp");
        w.timeline.start_scalar_phase_locked(
            Some(sp),
            PropertyKind::Rotate,
            0.0,
            std::f32::consts::TAU,
            0.9,
            Easing::Linear,
        );
        (pane, sp)
    };

    headless.step_window(win, 100.0).expect("f1");
    let ang1 = headless
        .window(win)
        .expect("win")
        .timeline
        .node_motion(spinner)
        .rotate_rad;
    assert!(ang1 > 0.5);
    assert!(headless.app.window_needs_work(win));

    {
        let w = headless.window_mut(win).expect("win");
        let _ = w
            .tree
            .set_layout_style(pane, Rc::new(LayoutStyle::default().display_none()));
    }
    headless.step_window(win, 16.0).expect("hide paint");
    assert!(!headless.app.window_needs_work(win));
    let idle_out = headless.step_window(win, 16.0).expect("hidden step");
    assert!(idle_out.idle);

    {
        let w = headless.window_mut(win).expect("win");
        let _ = w.tree.set_layout_style(
            pane,
            Rc::new(LayoutStyle::default().size(px(60.0), px(60.0))),
        );
    }
    let resume_out = headless.step_window(win, 100.0).expect("resume paint");
    assert!(!resume_out.idle);
    assert!(headless.app.window_needs_work(win));
    let ang2 = headless
        .window(win)
        .expect("win")
        .timeline
        .node_motion(spinner)
        .rotate_rad;
    assert!(
        ang2 > ang1,
        "phase-locked rotation should advance smoothly after resume: ang1={ang1}, ang2={ang2}"
    );
}
