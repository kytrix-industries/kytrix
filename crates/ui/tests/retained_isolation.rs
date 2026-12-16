use std::{cell::Cell, sync::Arc};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    color::Color,
    controls::{
        button::{SegmentedControl, SegmentedOption},
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader, ProgressBar, RatioBar, Spinner,
        },
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, Switch},
    },
    finance::gauge::ArcGauge,
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextSpan, TextWrap},
    theme::{TextRole, Theme},
};

#[test]
fn retained_controls_preserve_sibling_spinner_damage_rect_and_zero_batch_rebuilds() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "retained-isolation",
            LogicalSize::new(px(960.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (sw_sig, cb_sig, seg_sig, tab_sig, prog_sig, banner_sig, spinner_node, sw_thumb, sw_track) = {
        let (w, rt) = headless.window_and_reactive_mut(win).expect("win+rt");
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
                let show = LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(8.0), px(0.0));
                let hide = LayoutStyle::default().display_none();
                let _ = win.set_layout_style(
                    pane0,
                    if next == 0 {
                        show.clone()
                    } else {
                        hide.clone()
                    },
                );
                let _ = win.set_layout_style(pane1, if next == 1 { show } else { hide });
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
        let th = theme.clone();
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
        .node_motion(spinner_node)
        .rotate_rad;
    assert!(angle_before > 0.5);

    headless.reactive_mut().write(sw_sig, true);
    let sw_out = headless.step_window(win, 16.0).expect("switch toggle");
    assert!(headless.window(win).unwrap().is_alive(spinner_node));
    let angle_after_sw = headless
        .window(win)
        .unwrap()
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
            .has_active_animations_for(sw_thumb),
        "Switch toggle must launch thumb spring animation"
    );

    for _ in 0..40 {
        headless.step_window(win, 16.0).expect("spring settle");
    }
    let final_tx = headless
        .window(win)
        .unwrap()
        .node_motion(sw_thumb)
        .translate
        .x;
    assert!((final_tx - 16.0).abs() < 0.2);

    let img = headless.readback(win).expect("readback");
    let gt = headless
        .window(win)
        .unwrap()
        .node_geometry(sw_track)
        .unwrap();
    let on_acc = theme.palette.on_accent.to_srgb_u8();
    let acc = theme.palette.accent.to_srgb_u8();
    let dist_sq = |a: [u8; 4], b: [u8; 4]| -> i32 {
        (0..3)
            .map(|i| {
                let d = a[i] as i32 - b[i] as i32;
                d * d
            })
            .sum()
    };
    let mid_x = (gt.device_rect[0] + gt.device_rect[2]) as u32 / 2;
    let mut sum_x = 0u64;
    let mut cnt = 0u64;
    for y in gt.device_rect[1] as u32..gt.device_rect[3] as u32 {
        for x in gt.device_rect[0] as u32..gt.device_rect[2] as u32 {
            let px = img.pixel_at(x, y);
            if dist_sq(px, on_acc) < dist_sq(px, acc) {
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

    headless.reactive_mut().write(cb_sig, CheckState::Checked);
    headless.reactive_mut().write(seg_sig, 1usize);
    headless.reactive_mut().write(prog_sig, 0.85f32);
    headless.reactive_mut().write(
        banner_sig,
        (AlertTone::Success, SmolStr::new_static("Done")),
    );
    let angle_pre_batch = headless
        .window(win)
        .unwrap()
        .node_motion(spinner_node)
        .rotate_rad;
    headless
        .step_window(win, 16.0)
        .expect("multi signal update");
    assert!(headless.window(win).unwrap().is_alive(spinner_node));
    let angle_post_batch = headless
        .window(win)
        .unwrap()
        .node_motion(spinner_node)
        .rotate_rad;
    assert!(angle_post_batch != 0.0 && (angle_post_batch - angle_pre_batch).abs() > 0.01);

    headless.reactive_mut().write(tab_sig, 1usize);
    for _ in 0..20 {
        headless.step_window(win, 16.0).expect("tab1 settle");
    }
    assert!(
        !headless.app().window_needs_work(win),
        "hiding Tab 0 Spinner via Display::None must settle to zero-idle"
    );
    let idle_out = headless.step_window(win, 16.0).expect("tab1 idle");
    assert!(idle_out.idle);

    headless.reactive_mut().write(tab_sig, 0usize);
    headless.step_window(win, 16.0).expect("tab0 resume");
    assert!(headless.window(win).unwrap().is_alive(spinner_node));
    assert!(headless.app().window_needs_work(win));
}

#[test]
fn paint_only_text_skips_layout_and_consecutive_rect_motion_quads_batch() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "paint-only-and-batch",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (plain_node, rich_node, unseeded_node, bars, after_text_bar) = {
        let w = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
        let mut bars = Vec::with_capacity(20);
        for i in 0..20 {
            let b = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default()
                    .with_background(ctx.theme.palette.market_up.with_opacity(0.2)),
            );
            ctx.window.set_motion_scalar(b, PropertyKind::RectX, 200.0);
            ctx.window
                .set_motion_scalar(b, PropertyKind::RectY, i as f32 * 14.0);
            ctx.window
                .set_motion_scalar(b, PropertyKind::RectW, 40.0 + i as f32 * 4.0);
            ctx.window.set_motion_scalar(b, PropertyKind::RectH, 12.0);
            bars.push(b);
        }
        let mut ts = ctx
            .theme
            .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
        ts.align = TextAlign::End;
        ts.wrap = TextWrap::NoWrap;
        let plain_node = ctx.mount_text_styled(
            root,
            "100.00",
            ts.clone(),
            LayoutStyle::default().width(px(120.0)).height(px(20.0)),
        );
        let rich_node = ctx.mount_text_styled(
            root,
            "8.970",
            ts,
            LayoutStyle::default().width(px(120.0)).height(px(20.0)),
        );
        let unseeded_node = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column_reverse()
                .width(px(80.0))
                .height(px(20.0)),
            VisualStyle::default(),
        );
        let after_text_bar = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            VisualStyle::default().with_background(ctx.theme.palette.market_down.with_opacity(0.3)),
        );
        ctx.window
            .set_motion_scalar(after_text_bar, PropertyKind::RectX, 10.0);
        ctx.window
            .set_motion_scalar(after_text_bar, PropertyKind::RectY, 60.0);
        ctx.window
            .set_motion_scalar(after_text_bar, PropertyKind::RectW, 80.0);
        ctx.window
            .set_motion_scalar(after_text_bar, PropertyKind::RectH, 12.0);
        (plain_node, rich_node, unseeded_node, bars, after_text_bar)
    };

    let init = headless.step_window(win, 16.0).expect("init");
    assert!(init.did_layout);
    assert!(
        init.render_stats.draw_calls <= 8,
        "20 consecutive rect-override quads must coalesce, got {} draw calls",
        init.render_stats.draw_calls
    );
    let _ = (bars, after_text_bar);

    {
        let w = headless.window_mut(win).expect("win");
        assert!(!w.set_text_paint_only(plain_node, "100.00"));
        assert!(w.set_text_paint_only(plain_node, "101.25"));

        let existing = w.text_content(rich_node).cloned().expect("rich content");
        assert!(!w.set_text_content_paint_only(rich_node, existing.clone()));

        let mut next_spans = existing;
        next_spans.spans = vec![TextSpan {
            start: 4,
            end: 5,
            color: Some(Color::hex(0x575554)),
            font_weight: None,
            font_slant: None,
            underline: None,
        }];
        assert!(w.set_text_content_paint_only(rich_node, next_spans.clone()));
        assert!(!w.set_text_content_paint_only(rich_node, next_spans.clone()));

        let mut next_style = next_spans;
        let mut ov = next_style.style_override.clone().unwrap_or_default();
        ov.color = Color::hex(0x46C98E);
        next_style.style_override = Some(ov);
        assert!(w.set_text_content_paint_only(rich_node, next_style));

        assert!(w.set_text_content_paint_only(unseeded_node, TextContent::plain("seeded")));
    }

    let update = headless.step_window(win, 16.0).expect("paint-only step");
    assert!(!update.did_layout);
    assert!(update.did_paint);
    assert!(update.did_render);
}

fn count_nodes(w: &ui::app::Window) -> usize {
    let mut stack = vec![w.root()];
    let mut total = 0usize;
    while let Some(node) = stack.pop() {
        total += 1;
        stack.extend(w.children(node));
    }
    total
}

#[test]
fn segmented_control_switch_is_zero_layout_and_preserves_spinner_isolation() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "seg-isolation",
            LogicalSize::new(px(720.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (mut text_seg, mut icon_seg, mut custom_seg, spinner_node) = {
        let w = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let text_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "All"),
                SegmentedOption::new("b", "Split"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let icon_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon("i0", ui::kit::icon::IconName::Grid, "Grid"),
                SegmentedOption::icon("i1", ui::kit::icon::IconName::Layers, "Layers"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let (custom_seg, _) = SegmentedControl::new(
            vec![
                SegmentedOption::new("c0", "C0"),
                SegmentedOption::new("c1", "C1"),
            ],
            0,
        )
        .mount_custom(&mut ctx, root, |ctx, btn, _, _| {
            let dot = ctx.mount_box(
                btn,
                LayoutStyle::default().size(px(8.0), px(4.0)),
                VisualStyle::default().with_background(ctx.theme.palette.accent),
            );
            ctx.window.set_pointer_transparent(dot, true);
            dot
        });
        let spinner_node = Spinner::new(px(18.0)).mount(&mut ctx, root);
        (text_seg, icon_seg, custom_seg, spinner_node)
    };

    headless.step_window(win, 16.0).expect("initial");
    let baseline_nodes = count_nodes(headless.window(win).unwrap());

    for next in [1usize, 0usize] {
        let angle_before = headless
            .window(win)
            .unwrap()
            .node_motion(spinner_node)
            .rotate_rad;
        {
            let w = headless.window_mut(win).unwrap();
            assert!(text_seg.set_selected(w, next, &theme));
            assert!(icon_seg.set_selected(w, next, &theme));
            assert!(custom_seg.set_selected(w, next, &theme));
        }
        let out = headless.step_window(win, 16.0).expect("seg switch");
        assert!(!out.did_layout);
        assert_eq!(count_nodes(headless.window(win).unwrap()), baseline_nodes);
        let angle_after = headless
            .window(win)
            .unwrap()
            .node_motion(spinner_node)
            .rotate_rad;
        assert!(angle_after != angle_before);
    }
}

#[test]
fn retained_controls_preserve_sibling_brand_loader_phase_damage_rect_and_zero_rebuilds() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "retained-brand-loader-isolation",
            LogicalSize::new(px(960.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (sw_sig, vis_sig, loader_node, sw_thumb) = {
        let (w, rt) = headless.window_and_reactive_mut(win).expect("win+rt");
        let scope = rt.create_scope(None);
        let sw_sig = rt.create_signal_scoped(false, Some(scope));
        let vis_sig = rt.create_signal_scoped(true, Some(scope));

        let (root, sw_h, pane, loader_node) = {
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .column()
                    .padding(LogicalEdges::all(px(16.0)))
                    .gap(px(0.0), px(12.0)),
            );
            let sw_h = Switch::new(false)
                .label("Toggle Sibling")
                .mount_with(&mut ctx, root, || {});
            let pane = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            let loader_node = BrandLoader::new(px(36.0)).mount(&mut ctx, pane);
            (root, sw_h, pane, loader_node)
        };
        w.bind_scope(root, scope);

        let sw_thumb = sw_h.thumb();
        let th = Arc::clone(&theme);
        let mut sw = sw_h;
        rt.create_effect(w, Some(scope), move |rt, win| {
            sw.set_checked(win, *rt.read(sw_sig).unwrap(), &th);
        });
        let last_vis = Cell::new(true);
        rt.create_effect(w, Some(scope), move |rt, win| {
            let show = *rt.read(vis_sig).unwrap();
            if last_vis.replace(show) != show {
                let lay = if show {
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(8.0), px(0.0))
                } else {
                    LayoutStyle::default().display_none()
                };
                let _ = win.set_layout_style(pane, lay);
            }
        });

        (sw_sig, vis_sig, loader_node, sw_thumb)
    };

    headless.step_window(win, 16.0).expect("initial");
    let rebuilds_before = headless.batch_rebuilds(win);
    let vp_area = 960.0 * 640.0;
    for _ in 0..5 {
        let out = headless.step_window(win, 16.0).expect("loader frame");
        assert!(out.motion_only_update);
        assert!(!out.did_layout);
        assert!(!out.did_paint);
        let dmg = out.damage_rect.expect("brand loader damage_rect");
        assert!(
            dmg[2] * dmg[3] < vp_area * 0.05,
            "BrandLoader damage_rect must be localized, got {dmg:?}"
        );
    }
    assert_eq!(
        headless.batch_rebuilds(win),
        rebuilds_before,
        "animating BrandLoader must reuse BatchPlan with zero rebuilds"
    );

    let phase_before = headless
        .window(win)
        .unwrap()
        .node_motion(loader_node)
        .custom_scalar
        .expect("brand loader phase");

    headless.reactive_mut().write(sw_sig, true);
    let sw_out = headless.step_window(win, 16.0).expect("switch toggle");
    assert!(headless.window(win).unwrap().is_alive(loader_node));
    let phase_after_sw = headless
        .window(win)
        .unwrap()
        .node_motion(loader_node)
        .custom_scalar
        .expect("brand loader phase after switch");
    assert!(
        (phase_after_sw - phase_before).abs() > 1e-3,
        "toggling Switch must not reset BrandLoader phase: before={phase_before} after={phase_after_sw}"
    );
    let sw_dmg = sw_out.damage_rect.expect("switch damage_rect");
    assert!(
        sw_dmg[2] * sw_dmg[3] < vp_area * 0.25,
        "toggling Switch with sibling BrandLoader must localize damage_rect, got {sw_dmg:?}"
    );
    assert!(
        headless
            .window(win)
            .unwrap()
            .has_active_animations_for(sw_thumb)
    );

    for _ in 0..40 {
        headless.step_window(win, 16.0).expect("spring settle");
    }

    headless.reactive_mut().write(vis_sig, false);
    for _ in 0..20 {
        headless.step_window(win, 16.0).expect("hide settle");
    }
    assert!(
        !headless.app().window_needs_work(win),
        "hiding BrandLoader via Display::None must settle to zero-idle"
    );
    let idle_out = headless.step_window(win, 16.0).expect("hidden idle");
    assert!(idle_out.idle);

    headless.reactive_mut().write(vis_sig, true);
    let resume_out = headless.step_window(win, 16.0).expect("resume");
    assert!(!resume_out.idle);
    assert!(headless.app().window_needs_work(win));

    headless.window_mut(win).unwrap().set_reduce_motion(true);
    let _ = headless.step_window(win, 16.0).expect("rm settle");
    let rm_idle = headless.step_window(win, 16.0).expect("rm idle");
    assert!(rm_idle.idle);
}
