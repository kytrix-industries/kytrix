use std::{cell::Cell, rc::Rc, sync::Arc};

use ui::{
    color::Color,
    controls::{
        feedback::BrandLoader,
        navigation::ScrollArea,
        scrollbar::OverlayScrollbar,
        select::{Combobox, MultiCombobox, MultiSelect, SelectOption},
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ResourceManager},
    style::{Clip, LayoutStyle, VisualStyle},
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey},
        shaper::{TextShaper, TextSpan, TextStyle},
    },
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};

#[test]
fn dashboard_800_and_steady_state_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-dashboard",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("headless window");

    let (anim_node, a11y_target) = {
        let w = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut first_cell = root;
        let mut last_btn = root;
        for r in 0..80 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1200.0))
                    .height(px(18.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::hex(0x141923)),
            );
            for c in 0..10 {
                let cell = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(110.0)).height(px(16.0)),
                    VisualStyle::default().with_background(Color::hex(0x1C2331)),
                );
                ctx.set_a11y(cell, accesskit::Role::Button, format!("c-{r}-{c}"), None);
                if r == 0 && c == 0 {
                    first_cell = cell;
                }
                last_btn = cell;
            }
        }
        let boundary = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(260.0))
                .height(px(24.0))
                .clip(Clip::Bounds),
            VisualStyle::default(),
        );
        ctx.mount_text(
            boundary,
            "BTC-USDT 98,432.50",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        (first_cell, last_btn)
    };

    let init_out = headless.step_window(win, 16.0).expect("init frame");
    #[cfg(target_os = "macos")]
    assert!(
        init_out.render_stats.backend_name.starts_with("Metal")
            && !init_out
                .render_stats
                .backend_name
                .eq_ignore_ascii_case("wgpu")
    );
    let dashboard_800_draw_calls = init_out.render_stats.draw_calls as u64;
    assert!(
        dashboard_800_draw_calls > 0 && dashboard_800_draw_calls <= 16,
        "dashboard_800_draw_calls={dashboard_800_draw_calls}"
    );

    let mut idle_frames_rendered = 0u64;
    for _ in 0..6 {
        let o = headless.step_window(win, 16.0).expect("idle frame");
        if !o.idle {
            idle_frames_rendered += 1;
        }
    }
    assert_eq!(idle_frames_rendered, 0, "idle_frames_rendered");

    headless.window_mut(win).expect("w").mark_scene_dirty();
    let steady_out = headless.step_window(win, 16.0).expect("steady repaint");
    let glyph_atlas_steady_upload_bytes = steady_out.render_stats.atlas_upload_bytes;
    assert_eq!(
        glyph_atlas_steady_upload_bytes, 0,
        "glyph_atlas_steady_upload_bytes"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        glyph_atlas_steady_upload_bytes, 0,
        "steady_state_full_atlas_uploads"
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.animate_scalar(
            Some(anim_node),
            ui::animation::PropertyKind::Opacity,
            0.3,
            1.0,
            ui::animation::TransitionCurve::Timed {
                duration_s: 60.0,
                easing: ui::animation::Easing::Linear,
                repeat: ui::animation::RepeatMode::Infinite,
            },
            0.0,
        );
    }
    let _ = headless.step_window(win, 16.0).expect("motion prime");
    let rebuilds_before = headless.batch_rebuilds(win);
    let mut motion_only_layout_runs = 0u64;
    let mut motion_only_paint_runs = 0u64;
    for _ in 0..15 {
        let o = headless.step_window(win, 16.0).expect("motion step");
        if o.did_layout {
            motion_only_layout_runs += 1;
        }
        if o.did_paint {
            motion_only_paint_runs += 1;
        }
    }
    let motion_only_batch_rebuilds = headless.batch_rebuilds(win) - rebuilds_before;
    assert_eq!(motion_only_batch_rebuilds, 0, "motion_only_batch_rebuilds");
    assert_eq!(motion_only_layout_runs, 0, "motion_only_layout_runs");
    assert_eq!(motion_only_paint_runs, 0, "motion_only_paint_runs");

    headless
        .window_mut(win)
        .expect("w")
        .cancel_node_animations(anim_node);
    let _ = headless.step_window(win, 16.0).expect("settle");

    headless.activate_a11y(win);
    let full_update = headless.take_a11y_update(win).expect("initial a11y");
    assert!(full_update.nodes.len() > 500);
    headless
        .window_mut(win)
        .expect("w")
        .set_a11y_value(a11y_target, Some("v-inc".into()));
    let inc_update = headless.take_a11y_update(win).expect("inc a11y");
    let a11y_incremental_dirty_nodes = inc_update.nodes.len() as u64;
    assert!(
        (1..=4).contains(&a11y_incremental_dirty_nodes),
        "a11y_incremental_dirty_nodes={a11y_incremental_dirty_nodes}"
    );

    let mut rm = ResourceManager::new(1024 * 64);
    for i in 0..8 {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        rgba[0] = i as u8;
        rgba[3] = 255;
        rm.register_decoded_image(DecodedImage::from_srgb_rgba8(64, 64, rgba));
    }
    assert!(
        rm.used_bytes() <= rm.budget_bytes() && rm.eviction_count() > 0,
        "resource_lru_budget_enforced"
    );
}

#[test]
fn terminal_1080p_gpu_telemetry_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win1080 = headless
        .create_window(
            "inv-terminal-1080p",
            LogicalSize::new(px(1920.0), px(1080.0)),
            ScaleFactor::ONE,
        )
        .expect("1080p window");
    let quote_node = {
        let w = headless.window_mut(win1080).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let header = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(1920.0))
                .height(px(48.0)),
            VisualStyle::default()
                .with_background(Color::hex(0x18181C))
                .with_backdrop_blur(px(10.0)),
        );
        let quote = ctx.mount_text(
            header,
            "BTC-USDT 98,432.50",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default().width(px(220.0)).height(px(24.0)),
        );
        for r in 0..40 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1920.0))
                    .height(px(22.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::hex(0x141923)),
            );
            for c in 0..8 {
                let _ = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(220.0)).height(px(18.0)),
                    VisualStyle::default().with_background(if (r + c) % 2 == 0 {
                        Color::hex(0x1C2331)
                    } else {
                        Color::hex(0x18202D)
                    }),
                );
            }
        }
        quote
    };
    let _ = headless.step_window(win1080, 16.0).expect("1080p init");

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tel_before_tick = headless.gpu_telemetry(win1080).unwrap_or_default();
    for tick in 1..=10u64 {
        let _ = headless
            .window_mut(win1080)
            .expect("w")
            .set_text_paint_only(
                quote_node,
                format!("BTC-USDT {:.2}", 98_400.0 + (tick % 99) as f64),
            );
        let _ = headless.step_window(win1080, 16.0).expect("1080p tick");
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tel_after_tick = headless.gpu_telemetry(win1080).unwrap_or_default();

    #[cfg(target_os = "macos")]
    {
        let steady_state_arena_reallocs = tel_after_tick
            .upload_arena_reallocs
            .saturating_sub(tel_before_tick.upload_arena_reallocs);
        assert_eq!(
            steady_state_arena_reallocs, 0,
            "steady_state_arena_reallocs"
        );
        assert_eq!(
            tel_after_tick.command_allocators, 3,
            "metal_frame_ring_slots"
        );
        assert!(
            tel_after_tick.max_in_flight <= 3,
            "metal_max_in_flight_frames"
        );
    }

    #[cfg(target_os = "windows")]
    {
        let d3d12_steady_quote_tick_gpu_allocs = tel_after_tick
            .gpu_alloc_count
            .saturating_sub(tel_before_tick.gpu_alloc_count);
        let d3d12_partial_scissor_active = tel_after_tick
            .partial_scissor_frames
            .saturating_sub(tel_before_tick.partial_scissor_frames);
        let d3d12_committed_vram_mib = tel_after_tick.committed_gpu_bytes / (1024 * 1024);
        assert_eq!(
            tel_after_tick.command_allocators, 2,
            "d3d12_command_allocator_count"
        );
        assert!(
            tel_after_tick.max_in_flight <= 2,
            "d3d12_max_in_flight_frames"
        );
        assert!(
            d3d12_partial_scissor_active >= 1,
            "d3d12_partial_scissor_active"
        );
        assert_eq!(
            d3d12_steady_quote_tick_gpu_allocs, 0,
            "d3d12_steady_quote_tick_gpu_allocs"
        );
        assert!(d3d12_committed_vram_mib <= 96, "d3d12_committed_vram_mib");
    }

    headless
        .trim_idle_resources(win1080)
        .expect("trim idle resources");
}

#[test]
fn scrollbar_structural_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let swin = headless
        .create_window(
            "inv-scrollbar",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("sb win");
    let (sa, manual_sb) = {
        let w = headless.window_mut(swin).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(16.0), px(0.0)),
        );
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(240.0), px(200.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1200.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let manual_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(240.0), px(200.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let manual_sb = OverlayScrollbar::vertical().mount(&mut ctx, manual_host, |_| {});
        (sa, manual_sb)
    };
    let _ = headless.step_window(swin, 16.0).expect("sb init");
    {
        let w = headless.window_mut(swin).expect("w");
        manual_sb.sync(w, 200.0, 1000.0, 0.0);
    }
    let _ = headless.step_window(swin, 16.0).expect("manual init");

    let host_r = headless
        .window(swin)
        .expect("w")
        .node_screen_rect(sa.outer());
    let host_right = host_r.origin.x.0 + host_r.size.width.0;
    let host_y = host_r.origin.y.0;

    let mut scrollbar_noop_sync_non_idle = 0u64;
    for delta in [0.0f32, 0.02, 0.08] {
        {
            let w = headless.window_mut(swin).expect("w");
            manual_sb.sync(w, 200.0, 1000.0 + delta, 0.0);
        }
        if !headless.step_window(swin, 16.0).expect("noop").idle {
            scrollbar_noop_sync_non_idle += 1;
        }
    }
    assert_eq!(
        scrollbar_noop_sync_non_idle, 0,
        "scrollbar_noop_sync_non_idle"
    );

    let mut scrollbar_overflow_toggle_layouts = 0u64;
    for ct in [150.0f32, 1000.0] {
        {
            let w = headless.window_mut(swin).expect("w");
            manual_sb.sync(w, 200.0, ct, 0.0);
        }
        if headless.step_window(swin, 16.0).expect("toggle").did_layout {
            scrollbar_overflow_toggle_layouts += 1;
        }
    }
    assert_eq!(
        scrollbar_overflow_toggle_layouts, 0,
        "scrollbar_overflow_toggle_layouts"
    );

    let mut scrollbar_wheel_pulse_layouts = 0u64;
    headless.inject_input(
        swin,
        InputKind::Scroll {
            position: LogicalPoint::new(px(host_r.origin.x.0 + 40.0), px(host_y + 40.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    for dt in [16.0, 500.0, 120.0, 200.0] {
        if headless.step_window(swin, dt).expect("wheel").did_layout {
            scrollbar_wheel_pulse_layouts += 1;
        }
    }
    assert_eq!(
        scrollbar_wheel_pulse_layouts, 0,
        "scrollbar_wheel_pulse_layouts"
    );

    let rebuilds_before_hover = headless.batch_rebuilds(swin);
    let mut scrollbar_hover_expand_layouts = 0u64;
    let mut scrollbar_hover_anim_paint_or_layout = 0u64;
    headless.inject_input(
        swin,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(host_right - 4.0), px(host_y + 40.0)),
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..10 {
        let o = headless.step_window(swin, 1.0).expect("hover anim");
        if o.did_layout {
            scrollbar_hover_expand_layouts += 1;
        }
        if o.did_layout || o.did_paint || !o.motion_only_update {
            scrollbar_hover_anim_paint_or_layout += 1;
        }
    }
    for _ in 0..8 {
        if headless.step_window(swin, 20.0).expect("settle").did_layout {
            scrollbar_hover_expand_layouts += 1;
        }
    }
    let scrollbar_hover_expand_rebuilds = headless.batch_rebuilds(swin) - rebuilds_before_hover;
    assert_eq!(
        scrollbar_hover_expand_layouts, 0,
        "scrollbar_hover_expand_layouts"
    );
    assert_eq!(
        scrollbar_hover_expand_rebuilds, 0,
        "scrollbar_hover_expand_rebuilds"
    );
    assert_eq!(
        scrollbar_hover_anim_paint_or_layout, 0,
        "scrollbar_hover_anim_paint_or_layout"
    );

    let sb = sa.vertical_scrollbar().expect("sa vertical sb").clone();
    let hit_r = headless
        .window(swin)
        .expect("w")
        .node_motion(sb.hit_target())
        .rect_override()
        .expect("hit rect");
    let hx = hit_r[0] + hit_r[2] * 0.5;
    let hy = hit_r[1] + hit_r[3] * 0.5;
    let mut scrollbar_drag_layouts = 0u64;
    headless.inject_input(
        swin,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    if headless.step_window(swin, 16.0).expect("down").did_layout {
        scrollbar_drag_layouts += 1;
    }
    for dy in [15.0f32, 30.0, 45.0] {
        headless.inject_input(
            swin,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(hx), px(hy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        if headless.step_window(swin, 16.0).expect("move").did_layout {
            scrollbar_drag_layouts += 1;
        }
    }
    headless.inject_input(
        swin,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(hx), px(hy + 45.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    if headless.step_window(swin, 16.0).expect("up").did_layout {
        scrollbar_drag_layouts += 1;
    }
    assert_eq!(scrollbar_drag_layouts, 0, "scrollbar_drag_layouts");
}

#[test]
fn multi_combobox_2k_and_multi_select_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let ms_win = headless
        .create_window(
            "inv-multi-select",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("ms win");
    let ms_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let opts_2k: Vec<SelectOption> = (0..2000)
        .map(|i| {
            SelectOption::new(format!("id-{i}"), format!("Venue #{i:04} Spot/Perp"))
                .trigger_label(format!("V-{i:04}"))
                .meta(format!("Tier-{}", i % 7))
        })
        .collect();
    let (mut mc, mut ms) = {
        let w = headless.window_mut(ms_win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&ms_theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        for i in 0..200 {
            let b = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(16.0), px(16.0)),
                VisualStyle::default(),
            );
            ctx.set_a11y(b, accesskit::Role::Button, format!("sib-{i}"), None);
        }
        let mc_h = MultiCombobox::new(opts_2k.clone(), vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        let ms_h = MultiSelect::new(opts_2k, vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        (mc_h, ms_h)
    };
    let _ = headless.step_window(ms_win, 16.0).expect("ms init");

    {
        let w = headless.window_mut(ms_win).expect("w");
        assert!(mc.open(w, false));
    }
    let _ = headless.step_window(ms_win, 16.0).expect("mc open");

    let (multi_combobox_2k_mounted_rows, base_live, search_node) = {
        let w = headless.window(ms_win).expect("w");
        let panel = w.top_popup_root().expect("mc panel");
        let scroll_outer = *w.children(panel).last().expect("scroll outer");
        let vp = w.first_child(scroll_outer).expect("vp");
        let items_col = w.first_child(vp).expect("items_col");
        let mut stack = vec![panel];
        let mut sn: Option<NodeId> = None;
        while let Some(n) = stack.pop() {
            if w.editor(n).is_some() {
                sn = Some(n);
                break;
            }
            for c in w.children(n) {
                stack.push(c);
            }
        }
        (
            w.children(items_col).len() as u64,
            w.live_node_count() as u64,
            sn.expect("search node"),
        )
    };
    assert!(
        multi_combobox_2k_mounted_rows > 0 && multi_combobox_2k_mounted_rows <= 20,
        "multi_combobox_2k_mounted_rows={multi_combobox_2k_mounted_rows}"
    );

    let mut multi_combobox_2k_filter_live_node_churn = 0u64;
    for q in ["venue", "15", "spot", "zzzz_none", ""] {
        {
            let w = headless.window_mut(ms_win).expect("w");
            w.set_editor_text_undoable(search_node, q, true);
        }
        headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
        let _ = headless.step_window(ms_win, 16.0).expect("filter step");
        let cur_live = headless.window(ms_win).expect("w").live_node_count() as u64;
        multi_combobox_2k_filter_live_node_churn =
            multi_combobox_2k_filter_live_node_churn.max(cur_live.abs_diff(base_live));
    }
    assert_eq!(
        multi_combobox_2k_filter_live_node_churn, 0,
        "multi_combobox_2k_filter_live_node_churn"
    );

    let mut multi_combobox_2k_toggle_live_node_churn = 0u64;
    for i in 2..22 {
        {
            let w = headless.window_mut(ms_win).expect("w");
            let _ = mc.toggle(w, i, &ms_theme);
        }
        let _ = headless.step_window(ms_win, 16.0).expect("toggle step");
        let cur_live = headless.window(ms_win).expect("w").live_node_count() as u64;
        multi_combobox_2k_toggle_live_node_churn =
            multi_combobox_2k_toggle_live_node_churn.max(cur_live.abs_diff(base_live));
    }
    assert_eq!(
        multi_combobox_2k_toggle_live_node_churn, 0,
        "multi_combobox_2k_toggle_live_node_churn"
    );
    {
        let w = headless.window_mut(ms_win).expect("w");
        let _ = mc.close(w);
    }
    let _ = headless.step_window(ms_win, 16.0).expect("mc close");

    {
        let w = headless.window_mut(ms_win).expect("w");
        let _ = ms.set_selected(w, vec![0, 1, 2], &ms_theme);
    }
    let _ = headless.step_window(ms_win, 16.0).expect("ms settle 1");
    let _ = headless.step_window(ms_win, 16.0).expect("ms settle 2");
    let noop_changed = {
        let w = headless.window_mut(ms_win).expect("w");
        ms.set_selected(w, vec![2, 0, 2, 1], &ms_theme)
    };
    let noop_out = headless.step_window(ms_win, 16.0).expect("ms noop step");
    assert!(
        !noop_changed && noop_out.idle,
        "multi_select_noop_set_selected_idle"
    );

    {
        let w = headless.window_mut(ms_win).expect("w");
        assert!(ms.open(w, false));
    }
    let _ = headless.step_window(ms_win, 16.0).expect("ms open");
    let mut multi_select_toggle_layout_runs = 0u64;
    for idx in 3..8 {
        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(ms.toggle(w, idx, &ms_theme));
        }
        if headless
            .step_window(ms_win, 16.0)
            .expect("toggle")
            .did_layout
        {
            multi_select_toggle_layout_runs += 1;
        }
    }
    assert_eq!(
        multi_select_toggle_layout_runs, 0,
        "multi_select_toggle_layout_runs"
    );

    headless.activate_a11y(ms_win);
    let _ = headless.take_a11y_update(ms_win);
    {
        let w = headless.window_mut(ms_win).expect("w");
        assert!(ms.toggle(w, 9, &ms_theme));
    }
    let multi_select_toggle_a11y_dirty_nodes = headless
        .take_a11y_update(ms_win)
        .map_or(0, |u| u.nodes.len() as u64);
    assert!(
        (1..=4).contains(&multi_select_toggle_a11y_dirty_nodes),
        "multi_select_toggle_a11y_dirty_nodes={multi_select_toggle_a11y_dirty_nodes}"
    );
    let _ = Combobox::new(Vec::new(), None);
}

#[test]
fn brand_loader_1080p_and_d3d12_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let bl_win = headless
        .create_window(
            "inv-brand-loader-1080p",
            LogicalSize::new(px(1920.0), px(1080.0)),
            ScaleFactor::ONE,
        )
        .expect("bl win");
    let holder = {
        let w = headless.window_mut(bl_win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let holder = ctx.mount_box(
            root,
            LayoutStyle::default().column().gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );
        BrandLoader::new(px(36.0)).mount(&mut ctx, holder);
        let row = ctx.mount_box(
            holder,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        for _ in 0..8 {
            BrandLoader::new(px(24.0)).mount(&mut ctx, row);
        }
        holder
    };

    let init_out = headless.step_window(bl_win, 16.0).expect("bl init");
    let brand_loader_instanced_draw_calls = init_out.render_stats.draw_calls as u64;
    assert!(
        brand_loader_instanced_draw_calls > 0 && brand_loader_instanced_draw_calls <= 4,
        "brand_loader_instanced_draw_calls={brand_loader_instanced_draw_calls}"
    );

    let _ = headless.step_window(bl_win, 16.0).expect("bl prime");
    let rebuilds_before = headless.batch_rebuilds(bl_win);
    #[cfg(target_os = "windows")]
    let tel_before = headless.gpu_telemetry(bl_win).unwrap_or_default();
    let mut brand_loader_motion_layout_runs = 0u64;
    let mut brand_loader_motion_paint_runs = 0u64;
    for _ in 0..10 {
        let o = headless.step_window(bl_win, 16.0).expect("bl motion step");
        if o.did_layout {
            brand_loader_motion_layout_runs += 1;
        }
        if o.did_paint {
            brand_loader_motion_paint_runs += 1;
        }
    }
    #[cfg(target_os = "windows")]
    let tel_after = headless.gpu_telemetry(bl_win).unwrap_or_default();
    let brand_loader_motion_batch_rebuilds = headless.batch_rebuilds(bl_win) - rebuilds_before;
    assert_eq!(
        brand_loader_motion_batch_rebuilds, 0,
        "brand_loader_motion_batch_rebuilds"
    );
    assert_eq!(
        brand_loader_motion_layout_runs, 0,
        "brand_loader_motion_layout_runs"
    );
    assert_eq!(
        brand_loader_motion_paint_runs, 0,
        "brand_loader_motion_paint_runs"
    );

    #[cfg(target_os = "windows")]
    {
        let brand_loader_d3d12_partial_scissor_active = tel_after
            .partial_scissor_frames
            .saturating_sub(tel_before.partial_scissor_frames);
        let brand_loader_d3d12_steady_gpu_allocs = tel_after
            .gpu_alloc_count
            .saturating_sub(tel_before.gpu_alloc_count);
        assert!(
            brand_loader_d3d12_partial_scissor_active >= 1,
            "brand_loader_d3d12_partial_scissor_active"
        );
        assert_eq!(
            brand_loader_d3d12_steady_gpu_allocs, 0,
            "brand_loader_d3d12_steady_gpu_allocs"
        );
    }

    {
        let w = headless.window_mut(bl_win).expect("w");
        let _ = w.set_layout_style(holder, LayoutStyle::default().display_none());
    }
    let _ = headless.step_window(bl_win, 16.0).expect("bl hide settle");
    let mut brand_loader_hidden_non_idle = 0u64;
    for _ in 0..5 {
        if !headless.step_window(bl_win, 16.0).expect("hidden").idle {
            brand_loader_hidden_non_idle += 1;
        }
    }
    assert_eq!(
        brand_loader_hidden_non_idle, 0,
        "brand_loader_hidden_non_idle"
    );

    {
        let w = headless.window_mut(bl_win).expect("w");
        let _ = w.set_layout_style(
            holder,
            LayoutStyle::default().column().gap(px(0.0), px(12.0)),
        );
    }
    let _ = headless.step_window(bl_win, 16.0).expect("bl restore");
    headless
        .window_mut(bl_win)
        .expect("w")
        .set_reduce_motion(true);
    let _ = headless.step_window(bl_win, 16.0).expect("bl rm settle");
    let mut brand_loader_reduce_motion_non_idle = 0u64;
    for _ in 0..5 {
        if !headless.step_window(bl_win, 16.0).expect("rm").idle {
            brand_loader_reduce_motion_non_idle += 1;
        }
    }
    assert_eq!(
        brand_loader_reduce_motion_non_idle, 0,
        "brand_loader_reduce_motion_non_idle"
    );
}

#[test]
fn startup_first_frame_and_font_targeted_init_invariants() {
    let mut startup_headless = HeadlessApp::new(HeadlessBackend::Auto);
    let start_win = startup_headless
        .create_window(
            "inv-startup-first-frame",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("startup gate window");
    let layout_passes = Rc::new(Cell::new(0u64));
    {
        let w = startup_headless.window_mut(start_win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let lp = Rc::clone(&layout_passes);
        ctx.window.on_layout_change(root, move |_, _| {
            lp.set(lp.get() + 1);
        });
        let icon_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        for &name in IconName::ALL.iter().take(30) {
            let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, icon_row);
        }
        let _ = ctx.mount_text(
            root,
            "BTC-USDT 98,432.50 永续合约 启动首帧门禁",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
    }
    #[cfg(target_os = "windows")]
    let tel_before = startup_headless
        .gpu_telemetry(start_win)
        .unwrap_or_default();
    let first_out = startup_headless
        .step_window(start_win, 16.0)
        .expect("startup first frame");
    #[cfg(target_os = "windows")]
    let tel_after = startup_headless
        .gpu_telemetry(start_win)
        .unwrap_or_default();

    let first_frame_glyph_atlas_upload_bytes = first_out.render_stats.atlas_upload_bytes;
    assert!(
        first_frame_glyph_atlas_upload_bytes > 0 && first_frame_glyph_atlas_upload_bytes <= 524_288,
        "first_frame_glyph_atlas_upload_bytes={first_frame_glyph_atlas_upload_bytes}"
    );
    let first_frame_icon_30_draw_calls = first_out.render_stats.draw_calls as u64;
    assert!(
        first_frame_icon_30_draw_calls > 0 && first_frame_icon_30_draw_calls <= 6,
        "first_frame_icon_30_draw_calls={first_frame_icon_30_draw_calls}"
    );
    assert_eq!(layout_passes.get(), 1, "first_frame_layout_passes");

    #[cfg(target_os = "windows")]
    {
        assert_eq!(
            tel_after.upload_arena_reallocs, 0,
            "first_frame_upload_arena_reallocs"
        );
        let first_frame_icon_30_gpu_allocs = tel_after
            .gpu_alloc_count
            .saturating_sub(tel_before.gpu_alloc_count);
        assert!(
            first_frame_icon_30_gpu_allocs <= 4,
            "first_frame_icon_30_gpu_allocs={first_frame_icon_30_gpu_allocs}"
        );
        let d3d12_startup_committed_vram_mib = tel_after.committed_gpu_bytes.div_ceil(1024 * 1024);
        assert!(
            d3d12_startup_committed_vram_mib <= 96,
            "d3d12_startup_committed_vram_mib={d3d12_startup_committed_vram_mib}"
        );
    }

    let mut shaper = TextShaper::new();
    let style = TextStyle::default();
    let shaped = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style, None);
    assert!(shaped.width > 0.0);
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    assert!(
        !shaper.system_fonts_loaded(),
        "font_targeted_init_skips_system_scan"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_static_backdrop_kawase_passes_invariant() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-static-backdrop-kawase",
            LogicalSize::new(px(256.0), px(256.0)),
            ScaleFactor::ONE,
        )
        .expect("bd static win");
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(256.0), px(256.0)),
            VisualStyle::default().with_background(Color::hex(0x1E293B)),
        );
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(16.0), px(16.0))
                .size(px(96.0), px(64.0)),
            VisualStyle::default()
                .with_radius(px(6.0))
                .with_backdrop_blur(px(8.0)),
        );
    }
    let _ = headless.step_window(win, 16.0).expect("bd static frame 1");
    let single_passes = headless.kawase_pass_count(win);
    assert!(single_passes >= 2);
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = ctx.root();
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(140.0), px(16.0))
                .size(px(96.0), px(64.0)),
            VisualStyle::default()
                .with_radius(px(6.0))
                .with_backdrop_blur(px(8.0)),
        );
    }
    let _ = headless.step_window(win, 16.0).expect("bd static frame 2");
    let two_passes = headless
        .kawase_pass_count(win)
        .saturating_sub(single_passes);
    let static_backdrop_kawase_passes = two_passes.saturating_sub(single_passes);
    assert_eq!(
        static_backdrop_kawase_passes, 0,
        "static_backdrop_kawase_passes"
    );
}

#[test]
fn perf_suite_measures_and_reports_cleanly() {
    let mut suite = ui::perf::PerfSuite::new("test-integration");
    assert!(suite.rounds() >= 1);
    suite.measure_us("op_us", 1, 2, 1_000_000.0, || {
        std::hint::black_box(1u64);
    });
    suite.measure_batched_us("batched_us", 1, 2, 1_000_000.0, || {
        std::hint::black_box(2u64);
    });
    suite.measure_probe_us("probe_us", 1_000_000.0, || 1.0);
    assert_eq!(suite.report().metrics.len(), 3);
    assert!(suite.to_json().contains("\"metrics\""));
}

#[test]
fn mask_atlas_r8_1bpp_upload_budget() {
    assert_eq!(AtlasKind::Mask.bytes_per_pixel(), 1);
    assert_eq!(AtlasKind::Color.bytes_per_pixel(), 4);

    let mut shaper = TextShaper::new();
    let style = TextStyle::default().with_size(px(14.0));
    let shaped = shaper.shape("BTC外观服务器管理新增代理", &[], &style, None);
    let mut atlas = GlyphAtlas::new(512, 2);
    let mut uploaded_any = false;
    for run in shaped.lines.iter().flat_map(|l| &l.runs) {
        for g in &run.glyphs {
            let key = GlyphKey::new(
                run.font_key,
                g.glyph_id,
                run.font_size,
                0,
                run.skew_deg,
                run.embolden,
                true,
                &run.normalized_coords,
            );
            if let Some(entry) =
                atlas.get_or_rasterize(&run.font_data, key, &run.normalized_coords, 0)
            {
                assert_eq!(entry.kind, AtlasKind::Mask);
                uploaded_any = true;
            }
        }
    }
    assert!(uploaded_any);
    let (kind, sz, _, _, backing) = atlas.page_info(0).expect("mask page");
    assert_eq!(kind, AtlasKind::Mask);
    assert_eq!(backing.len(), sz as usize * sz as usize);
    let dirty = atlas.drain_dirty_uploads();
    assert!(!dirty.is_empty());
    for rect in dirty {
        assert_eq!(
            rect.pixels.len(),
            rect.width as usize * rect.height as usize
        );
    }

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-mask-r8-budget",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        for &name in IconName::ALL.iter().take(16) {
            let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, root);
        }
        let _ = ctx.mount_text(
            root,
            "BTC-USDT 98,432.50 外观 服务器管理 新增代理 永续合约",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
    }
    let init_out = headless.step_window(win, 16.0).expect("init");
    assert!(
        init_out.render_stats.atlas_upload_bytes > 0
            && init_out.render_stats.atlas_upload_bytes <= 131_072,
        "atlas_upload_bytes={}",
        init_out.render_stats.atlas_upload_bytes
    );

    headless.window_mut(win).expect("w").mark_scene_dirty();
    let steady_out = headless.step_window(win, 16.0).expect("steady");
    assert_eq!(steady_out.render_stats.atlas_upload_bytes, 0);
}

#[test]
fn fast_shaper_ascii_and_cjk_hit_invariant() {
    let mut shaper = TextShaper::new();
    let _ = shaper.set_locale(Some("zh-CN"));
    let labels = [
        "BTC-USDT",
        "98,432.50",
        "Settings",
        "Add Proxy",
        "API Key",
        "外观",
        "服务器管理",
        "新增代理",
        "永续合约 +12.5%",
        "Proxy 服务器 01",
    ];
    for fs in [12.0f32, 14.0, 16.0] {
        let style = TextStyle::default().with_size(px(fs));
        for label in labels {
            let plain = shaper.shape(label, &[], &style, None);
            assert!(
                plain.used_fast_path,
                "expected fast path hit for plain '{label}' @ {fs}"
            );
            assert_eq!(plain.lines.len(), 1);
            assert!(plain.width > 0.0);

            let color_span = [TextSpan {
                start: 0,
                end: label.len(),
                color: Some(Color::hex(0xEDEBE6)),
                font_weight: None,
                font_slant: None,
                underline: None,
            }];
            let colored = shaper.shape(label, &color_span, &style, None);
            assert!(
                colored.used_fast_path,
                "expected fast path hit for color-span '{label}' @ {fs}"
            );
            assert_eq!(colored.lines.len(), 1);
        }
    }
}
