use std::{cell::Cell, rc::Rc, sync::Arc};

use smol_str::SmolStr;
use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
};
use ui_kit::{
    controls::{
        button::{SegmentedControl, SegmentedOption},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, RatioBar, Spinner},
        tabs::{TabBar, TabItem, TabStyle},
        toggle::{CheckState, Checkbox, Switch},
    },
    finance::gauge::ArcGauge,
    kit::{context::UiContext, surface::CanvasRoot},
    theme::Theme,
};

#[test]
fn retained_controls_preserve_sibling_spinner_damage_rect_and_zero_batch_rebuilds() {
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "retained-isolation",
            LogicalSize::new(px(960.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (sw_sig, cb_sig, seg_sig, tab_sig, prog_sig, banner_sig, spinner_node, sw_thumb, sw_track) = {
        let (w, rt) = headless.app.window_and_reactive_mut(win).expect("win+rt");
        let scope = rt.create_scope(None);
        let sw_sig = rt.create_signal_scoped(false, Some(scope));
        let cb_sig = rt.create_signal_scoped(CheckState::Unchecked, Some(scope));
        let seg_sig = rt.create_signal_scoped(0usize, Some(scope));
        let tab_sig = rt.create_signal_scoped(0usize, Some(scope));
        let prog_sig = rt.create_signal_scoped(0.4f32, Some(scope));
        let banner_sig =
            rt.create_signal_scoped((AlertTone::Info, SmolStr::new_static("Ready")), Some(scope));

        let (
            root,
            sw_h,
            cb_h,
            seg_h,
            tab_h,
            pane0,
            pane1,
            spinner_node,
            prog_h,
            ratio_h,
            gauge_h,
            banner_h,
            badge_h,
        ) = {
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .column()
                    .padding(LogicalEdges::all(px(16.0)))
                    .gap(px(0.0), px(10.0)),
            );
            let sw_h = Switch::new(false)
                .label("Reduce Only")
                .mount_with(&mut ctx, root, || {});
            let cb_h =
                Checkbox::new("Post Only", CheckState::Unchecked).mount_with(&mut ctx, root, || {});
            let seg_h = SegmentedControl::new(
                vec![
                    SegmentedOption::new("a", "Spot"),
                    SegmentedOption::new("b", "Perp"),
                ],
                0,
            )
            .mount_with(&mut ctx, root, |_| {});
            let tab_h = TabBar::new(
                vec![TabItem::new("t0", "Overview"), TabItem::new("t1", "Logs")],
                0,
            )
            .style(TabStyle::Underline)
            .mount_with(&mut ctx, root, |_| {});
            let pane0 = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                Default::default(),
            );
            let badge_h = Badge::new("LIVE")
                .tone(BadgeTone::Up)
                .live_dot(true)
                .mount(&mut ctx, pane0);
            let spinner_node = Spinner::new(px(18.0)).mount(&mut ctx, pane0);
            let pane1 = ctx.mount_box(
                root,
                LayoutStyle::default().column().display_none(),
                Default::default(),
            );
            let prog_h = ProgressBar::new(0.4).mount(&mut ctx, root);
            let ratio_h = RatioBar::new(0.4).mount(&mut ctx, root);
            let p = ctx.theme.palette;
            let gauge_h = ArcGauge::new(
                40,
                "Fear",
                px(160.0),
                px(100.0),
                [p.danger, p.warning, p.text_muted, p.info, p.market_up],
            )
            .mount(&mut ctx, root);
            let banner_h = AlertBanner::new("Ready", AlertTone::Info)
                .detail("Initial")
                .mount(&mut ctx, root);
            (
                root,
                sw_h,
                cb_h,
                seg_h,
                tab_h,
                pane0,
                pane1,
                spinner_node,
                prog_h,
                ratio_h,
                gauge_h,
                banner_h,
                badge_h,
            )
        };
        w.bind_scope(root, scope);

        let sw_thumb = sw_h.thumb();
        let sw_track = sw_h.track();

        let th = theme.clone();
        let mut sw = sw_h;
        rt.create_effect(w, Some(scope), move |rt, win| {
            sw.set_checked(win, *rt.read(sw_sig).unwrap(), &th);
        });
        let th = theme.clone();
        let mut cb = cb_h;
        rt.create_effect(w, Some(scope), move |rt, win| {
            cb.set_state(win, *rt.read(cb_sig).unwrap(), &th);
        });
        let th = theme.clone();
        let mut seg = seg_h;
        rt.create_effect(w, Some(scope), move |rt, win| {
            seg.set_selected(win, *rt.read(seg_sig).unwrap(), &th);
        });
        let th = theme.clone();
        let mut tab = tab_h;
        let last_tab = Cell::new(0usize);
        rt.create_effect(w, Some(scope), move |rt, win| {
            let next = *rt.read(tab_sig).unwrap();
            tab.set_active(win, next, &th);
            if last_tab.replace(next) != next {
                let show = Rc::new(
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(8.0), px(0.0)),
                );
                let hide = Rc::new(LayoutStyle::default().display_none());
                let _ = win.tree.set_layout_style(
                    pane0,
                    if next == 0 {
                        show.clone()
                    } else {
                        hide.clone()
                    },
                );
                let _ = win
                    .tree
                    .set_layout_style(pane1, if next == 1 { show } else { hide });
            }
        });
        let th = theme.clone();
        let mut prog = prog_h;
        let mut ratio = ratio_h;
        let mut gauge = gauge_h;
        let mut badge = badge_h;
        rt.create_effect(w, Some(scope), move |rt, win| {
            let v = *rt.read(prog_sig).unwrap();
            let score = (v * 100.0).round() as u8;
            prog.set_value(win, v);
            ratio.set_ratio(win, v);
            gauge.set_score(win, score, "Greed", &th);
            badge.set_content(win, "SYNC", BadgeTone::Info, &th);
        });
        let th = theme;
        let mut banner = banner_h;
        rt.create_effect(w, Some(scope), move |rt, win| {
            let (tone, title) = rt.read(banner_sig).unwrap().clone();
            banner.set_content(win, tone, title, Some(SmolStr::new_static("Updated")), &th);
        });

        (
            sw_sig,
            cb_sig,
            seg_sig,
            tab_sig,
            prog_sig,
            banner_sig,
            spinner_node,
            sw_thumb,
            sw_track,
        )
    };

    headless.step_window(win, 16.0).expect("initial");
    headless
        .step_window(win, 150.0)
        .expect("settle tab underline");
    let rebuilds_before_spin = headless.batch_rebuilds(win);
    for _ in 0..5 {
        let out = headless.step_window(win, 16.0).expect("spin frame");
        assert!(out.motion_only_update);
        assert!(out.damage_rect.is_some());
    }
    assert_eq!(
        headless.batch_rebuilds(win),
        rebuilds_before_spin,
        "rotating Spinner must reuse BatchPlan with zero rebuilds"
    );

    let angle_before = headless
        .window(win)
        .unwrap()
        .timeline
        .node_motion(spinner_node)
        .rotate_rad;
    assert!(angle_before > 0.5);

    headless.app.reactive.write(sw_sig, true);
    let sw_out = headless.step_window(win, 16.0).expect("switch toggle");
    assert!(headless.window(win).unwrap().tree.is_alive(spinner_node));
    let angle_after_sw = headless
        .window(win)
        .unwrap()
        .timeline
        .node_motion(spinner_node)
        .rotate_rad;
    assert!(
        angle_after_sw > angle_before,
        "toggling Switch must never reset sibling Spinner: before={angle_before} after={angle_after_sw}"
    );
    let dmg = sw_out.damage_rect.expect("switch damage_rect");
    let vp_area = 960.0 * 640.0;
    assert!(
        dmg[2] * dmg[3] < vp_area * 0.25,
        "toggling Switch must produce localized damage_rect, got {dmg:?}"
    );
    assert!(
        headless
            .window(win)
            .unwrap()
            .timeline
            .has_active_for(sw_thumb),
        "Switch toggle must launch thumb spring animation"
    );

    for _ in 0..40 {
        headless.step_window(win, 16.0).expect("spring settle");
    }
    let final_tx = headless
        .window(win)
        .unwrap()
        .timeline
        .node_motion(sw_thumb)
        .translate
        .x;
    assert!((final_tx - 14.0).abs() < 0.2);

    let img = headless.readback(win).expect("readback");
    let gt = headless
        .window(win)
        .unwrap()
        .tree
        .geometry(sw_track)
        .unwrap();
    let mid_x = (gt.device_rect[0] + gt.device_rect[2]) as u32 / 2;
    let mut sum_x = 0u64;
    let mut cnt = 0u64;
    for y in gt.device_rect[1] as u32..gt.device_rect[3] as u32 {
        for x in gt.device_rect[0] as u32..gt.device_rect[2] as u32 {
            if img.pixel_at(x, y)[0] > 140 {
                sum_x += x as u64;
                cnt += 1;
            }
        }
    }
    assert!(cnt > 16);
    assert!(
        (sum_x / cnt) as u32 > mid_x,
        "checked Switch thumb must render on right half of track"
    );

    headless.app.reactive.write(cb_sig, CheckState::Checked);
    headless.app.reactive.write(seg_sig, 1usize);
    headless.app.reactive.write(prog_sig, 0.85f32);
    headless.app.reactive.write(
        banner_sig,
        (AlertTone::Success, SmolStr::new_static("Done")),
    );
    let angle_pre_batch = headless
        .window(win)
        .unwrap()
        .timeline
        .node_motion(spinner_node)
        .rotate_rad;
    headless
        .step_window(win, 16.0)
        .expect("multi signal update");
    assert!(headless.window(win).unwrap().tree.is_alive(spinner_node));
    let angle_post_batch = headless
        .window(win)
        .unwrap()
        .timeline
        .node_motion(spinner_node)
        .rotate_rad;
    assert!(angle_post_batch != 0.0 && (angle_post_batch - angle_pre_batch).abs() > 0.01);

    headless.app.reactive.write(tab_sig, 1usize);
    for _ in 0..20 {
        headless.step_window(win, 16.0).expect("tab1 settle");
    }
    assert!(
        !headless.app.window_needs_work(win),
        "hiding Tab 0 Spinner via Display::None must settle to zero-idle"
    );
    let idle_out = headless.step_window(win, 16.0).expect("tab1 idle");
    assert!(idle_out.idle);

    headless.app.reactive.write(tab_sig, 0usize);
    headless.step_window(win, 16.0).expect("tab0 resume");
    assert!(headless.window(win).unwrap().tree.is_alive(spinner_node));
    assert!(headless.app.window_needs_work(win));
}
