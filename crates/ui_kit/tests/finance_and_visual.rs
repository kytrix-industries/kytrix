use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    render::RgbaImage,
    style::LayoutStyle,
};
use ui_kit::prelude::*;

fn luma_at(img: &RgbaImage, x: u32, y: u32) -> f32 {
    let idx = ((y * img.width + x) * 4) as usize;
    0.2126 * img.pixels[idx] as f32
        + 0.7152 * img.pixels[idx + 1] as f32
        + 0.0722 * img.pixels[idx + 2] as f32
}

#[test]
fn virtual_data_grid_scales_to_50k_rows_and_tick_flash_uses_motion_only() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "finance-perf",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (flash_row, mounted_count) = {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
        );
        let card = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, root);

        let mut model = DataGridModel::uniform(50_000, ctx.theme.density.row_height, px(260.0));
        model.scroll_to(px(500_000.0));
        let grid = DataGrid::new(vec![
            GridColumn::new("sym", "Instrument", 1.2),
            GridColumn::new("px", "Price", 1.0).numeric(),
        ]);
        let (_, range, rows) = grid.mount_virtual(&mut ctx, card, &model, |ctx, cell, r, c, _| {
            if c == 0 {
                ctx.mount_text(
                    cell,
                    format!("SYM-{r}"),
                    TextRole::Label,
                    ctx.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
            } else {
                NumericText::from_price(100.0 + (r % 500) as f64 * 0.25, 2).mount(
                    ctx,
                    cell,
                    LayoutStyle::default().width_percent(1.0),
                );
            }
        });
        assert!(range.start > 10_000);
        assert!(
            rows.len() <= 20,
            "expected virtualized window, mounted {}",
            rows.len()
        );
        let first_row = rows[0];
        (first_row, rows.len())
    };
    assert!(mounted_count >= 10);

    let f1 = headless.step_window(win, 16.0).expect("f1");
    assert!(f1.did_layout && f1.did_render);
    let f_idle = headless.step_window(win, 16.0).expect("idle");
    assert!(f_idle.idle, "steady state must render zero frames");

    {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        ctx.trigger_tick_flash(flash_row, true);
    }
    let f_flash = headless.step_window(win, 16.0).expect("flash");
    assert!(f_flash.did_render);
    assert!(
        !f_flash.did_layout,
        "tick flash must NOT trigger layout recalculation"
    );

    let mut reached_idle = false;
    for _ in 0..45 {
        let out = headless.step_window(win, 16.0).expect("step");
        if out.idle {
            reached_idle = true;
            break;
        }
    }
    assert!(reached_idle, "tick flash must return cleanly to zero-idle");
}

fn render_graphite_panel_scene(backend: HeadlessBackend) -> RgbaImage {
    let mut headless = HeadlessApp::new(backend);
    let win = headless
        .create_window(
            "visual-parity",
            LogicalSize::new(px(460.0), px(280.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();
    {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, theme);
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(14.0)))
                .gap(px(10.0), px(0.0)),
        );

        let left = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(230.0))
                    .height_percent(1.0),
            )
            .mount(&mut ctx, root);
        PanelHeader::new("BTC-PERP")
            .subtitle("15m")
            .mount(&mut ctx, left);
        let bars = [
            OhlcBar {
                open: 100.0,
                high: 108.0,
                low: 97.0,
                close: 105.0,
                volume: 300.0,
            },
            OhlcBar {
                open: 105.0,
                high: 112.0,
                low: 102.0,
                close: 109.0,
                volume: 420.0,
            },
            OhlcBar {
                open: 109.0,
                high: 111.0,
                low: 103.0,
                close: 104.0,
                volume: 260.0,
            },
            OhlcBar {
                open: 104.0,
                high: 116.0,
                low: 103.0,
                close: 114.0,
                volume: 540.0,
            },
            OhlcBar {
                open: 114.0,
                high: 120.0,
                low: 110.0,
                close: 118.0,
                volume: 610.0,
            },
        ];
        CandlestickChartView::new(&bars, px(228.0), px(210.0)).mount(&mut ctx, left);

        let right = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .height_percent(1.0),
            )
            .mount(&mut ctx, root);
        PanelHeader::new("Order Book").mount(&mut ctx, right);
        DepthRow::new("94,285.5", "4.820", "12.40", 0.72, DepthSide::Ask).mount(&mut ctx, right);
        DepthRow::new("94,284.0", "6.140", "18.54", 0.85, DepthSide::Bid).mount(&mut ctx, right);
    }
    headless.step_window(win, 16.0).expect("step");
    headless.readback(win).expect("readback")
}

#[test]
fn graphite_glass_panel_cpu_vs_wgpu_parity_and_top_rim() {
    let cpu = render_graphite_panel_scene(HeadlessBackend::CpuReference);
    let gpu = render_graphite_panel_scene(HeadlessBackend::WgpuAuto);

    let diff = cpu.diff(&gpu, 10).expect("diff");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(
        ratio < 0.08,
        "cpu vs gpu visual parity exceeded threshold: {diff:?}"
    );
    let max_patch = |cx: u32, cy: u32| -> f32 {
        let mut best = 0.0f32;
        for dy in 0..=2 {
            for dx in 0..=2 {
                best = best.max(luma_at(&gpu, cx + dx, cy + dy));
            }
        }
        best
    };
    let top_mid = max_patch(128, 14);
    let bottom_mid = max_patch(128, 264);
    assert!(
        top_mid > bottom_mid + 8.0,
        "top-weighted continuous rim ({top_mid}) must be brighter than bottom edge ({bottom_mid})"
    );
}

#[test]
fn phosphor_icons_parse_and_rasterize_at_1x_and_2x_dpr() {
    let mut ids = ahash::AHashSet::with_capacity(IconName::ALL.len());
    for name in IconName::ALL {
        assert!(
            name.svg_source().contains("fill=\"currentColor\""),
            "{name:?} must be a monochrome currentColor Phosphor SVG"
        );
        assert!(
            ids.insert(name.resource_id()),
            "{name:?} must have a unique ResourceId"
        );
        for (scale, expected) in [(ScaleFactor::ONE, 16u32), (ScaleFactor::new(2.0), 32u32)] {
            let img = Icon::new(name).size(px(16.0)).rasterize(scale);
            assert_eq!(img.width, expected, "{name:?} width at {scale:?}");
            assert_eq!(img.height, expected, "{name:?} height at {scale:?}");
            let mut lit_pixels = 0usize;
            for px_rgba in img.pixels.as_chunks::<4>().0 {
                if px_rgba[3] > 0 {
                    lit_pixels += 1;
                    assert_eq!(
                        px_rgba[0], px_rgba[3],
                        "{name:?} R must match white premul A"
                    );
                    assert_eq!(
                        px_rgba[1], px_rgba[3],
                        "{name:?} G must match white premul A"
                    );
                    assert_eq!(
                        px_rgba[2], px_rgba[3],
                        "{name:?} B must match white premul A"
                    );
                }
            }
            assert!(
                lit_pixels > 0,
                "{name:?} rasterized at {expected}px must have visible pixels"
            );
        }
    }
}

#[test]
fn phosphor_icons_multi_size_tint_cpu_vs_wgpu_parity() {
    let render = |backend: HeadlessBackend| -> RgbaImage {
        let mut headless = HeadlessApp::new(backend);
        let win = headless
            .create_window(
                "icon-parity",
                LogicalSize::new(px(320.0), px(120.0)),
                ScaleFactor::ONE,
            )
            .expect("window");
        {
            let w = headless.window_mut(win).expect("window");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .padding(LogicalEdges::all(px(16.0)))
                    .gap(px(12.0), px(0.0)),
            );
            let p = ctx.theme.palette;
            Icon::new(IconName::Search)
                .size(px(14.0))
                .color(p.text_primary)
                .mount(&mut ctx, root);
            Icon::new(IconName::Search)
                .size(px(28.0))
                .color(p.accent)
                .mount(&mut ctx, root);
            Icon::new(IconName::Settings)
                .size(px(20.0))
                .color(p.market_up)
                .mount(&mut ctx, root);
            Icon::new(IconName::AlertTriangle)
                .size(px(24.0))
                .color(p.market_down)
                .mount(&mut ctx, root);
            Icon::new(IconName::Wallet)
                .size(px(18.0))
                .color(p.text_secondary)
                .mount(&mut ctx, root);
        }
        headless.step_window(win, 16.0).expect("step");
        headless.readback(win).expect("readback")
    };

    let cpu = render(HeadlessBackend::CpuReference);
    let gpu = render(HeadlessBackend::WgpuAuto);
    let diff = cpu.diff(&gpu, 8).expect("diff");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(
        ratio < 0.02,
        "phosphor icon cpu vs gpu parity exceeded threshold: {diff:?}"
    );
    let accent_lit = gpu
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[2] > 150 && px[1] > 100)
        .count();
    let up_lit = gpu
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[1] > 150 && px[0] < 100)
        .count();
    let down_lit = gpu
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 150 && px[1] < 100)
        .count();
    assert!(accent_lit > 10, "tinted accent Search icon must render");
    assert!(up_lit > 10, "tinted market_up Settings icon must render");
    assert!(
        down_lit > 10,
        "tinted market_down AlertTriangle icon must render"
    );
}

#[test]
fn switch_and_radio_symmetric_centering_across_dprs() {
    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        for checked in [false, true] {
            let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
            let win = headless
                .create_window(
                    "symmetry-check",
                    LogicalSize::new(px(260.0), px(120.0)),
                    ScaleFactor::new(dpr),
                )
                .expect("window");

            let (track_node, thumb_node, radio_outer, radio_dot) = {
                let w = headless.window_mut(win).expect("window");
                let mut ctx = UiContext::new(w, Theme::dark());
                let root = CanvasRoot::mount(
                    &mut ctx,
                    LayoutStyle::default()
                        .column()
                        .padding(LogicalEdges::all(px(13.0)))
                        .gap(px(0.0), px(11.0)),
                );
                let (sw_row, thumb) =
                    Switch::new(checked)
                        .label("Auto-Follow")
                        .mount_with(&mut ctx, root, || {});
                let track = ctx.window.tree.first_child(sw_row).expect("track");
                let (_, radio_rows) = RadioGroup::new(
                    vec![RadioOption::new("a", "Cross"), RadioOption::new("b", "Iso")],
                    0,
                )
                .mount(&mut ctx, root);
                let r_outer = ctx.window.tree.first_child(radio_rows[0]).expect("outer");
                let r_dot = ctx.window.tree.first_child(r_outer).expect("dot");
                (track, thumb, r_outer, r_dot)
            };

            headless.step_window(win, 16.0).expect("step");
            let img = headless.readback(win).expect("readback");
            let w = headless.window(win).expect("window");

            let gt = w.tree.geometry(track_node).expect("track geom");
            let gth = w.tree.geometry(thumb_node).expect("thumb geom");
            let top_gap = gth.physical_rect.origin.y.value() - gt.physical_rect.origin.y.value();
            let bot_gap = (gt.physical_rect.origin.y.value()
                + gt.physical_rect.size.height.value())
                - (gth.physical_rect.origin.y.value() + gth.physical_rect.size.height.value());
            assert!(
                (top_gap - bot_gap).abs() < 0.01,
                "dpr={dpr} checked={checked}: switch thumb vertical gaps top={top_gap} bot={bot_gap}"
            );

            let gro = w.tree.geometry(radio_outer).expect("radio outer");
            let grd = w.tree.geometry(radio_dot).expect("radio dot");
            let r_top = grd.physical_rect.origin.y.value() - gro.physical_rect.origin.y.value();
            let r_bot = (gro.physical_rect.origin.y.value()
                + gro.physical_rect.size.height.value())
                - (grd.physical_rect.origin.y.value() + grd.physical_rect.size.height.value());
            let r_left = grd.physical_rect.origin.x.value() - gro.physical_rect.origin.x.value();
            let r_right = (gro.physical_rect.origin.x.value()
                + gro.physical_rect.size.width.value())
                - (grd.physical_rect.origin.x.value() + grd.physical_rect.size.width.value());
            assert!(
                (r_top - r_bot).abs() < 0.01 && (r_left - r_right).abs() < 0.01,
                "dpr={dpr}: radio dot asymmetric top={r_top} bot={r_bot} left={r_left} right={r_right}"
            );

            let y0 = gt.device_rect.y0.0 as u32;
            let y1 = (gt.device_rect.y1.0 - 1) as u32;
            let x0 = gt.device_rect.x0.0 as u32;
            let x1 = (gt.device_rect.x1.0 - 1) as u32;
            let mut sum_x = 0u64;
            let mut cnt = 0u64;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    if img.pixel_at(x, y)[0] > 140 {
                        sum_x += x as u64;
                        cnt += 1;
                    }
                }
            }
            assert!(
                cnt > 16,
                "dpr={dpr} checked={checked}: thumb must be visible"
            );
            let thumb_cx = (sum_x / cnt) as u32;
            let mut thumb_top = u32::MAX;
            let mut thumb_bot = 0u32;
            for y in y0..=y1 {
                if img.pixel_at(thumb_cx, y)[0] > 140 {
                    thumb_top = thumb_top.min(y);
                    thumb_bot = thumb_bot.max(y);
                }
            }
            let rendered_top_margin = thumb_top - y0;
            let rendered_bot_margin = y1 - thumb_bot;
            assert_eq!(
                rendered_top_margin, rendered_bot_margin,
                "dpr={dpr} checked={checked}: rendered thumb margins top={rendered_top_margin} != bot={rendered_bot_margin}"
            );
        }
    }
}

#[test]
fn checkbox_equal_size_centered_symbols_and_whole_row_hover_press() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use ui_core::{
        event::{InputKind, Modifiers, PointerButton},
        math::LogicalPoint,
    };

    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
        let win = headless
            .create_window(
                "checkbox-symmetry",
                LogicalSize::new(px(460.0), px(140.0)),
                ScaleFactor::new(dpr),
            )
            .expect("window");

        let (b_un, b_mix, mix_bar, b_chk, chk_icon) = {
            let w = headless.window_mut(win).expect("window");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .padding(LogicalEdges::all(px(16.0)))
                    .gap(px(18.0), px(0.0)),
            );
            let r_un =
                Checkbox::new("Unchecked", CheckState::Unchecked).mount_with(&mut ctx, root, || {});
            let r_mix =
                Checkbox::new("Mixed", CheckState::Indeterminate).mount_with(&mut ctx, root, || {});
            let r_chk =
                Checkbox::new("Checked", CheckState::Checked).mount_with(&mut ctx, root, || {});
            let b_un = ctx.window.tree.first_child(r_un).expect("b_un");
            let b_mix = ctx.window.tree.first_child(r_mix).expect("b_mix");
            let mix_bar = ctx.window.tree.first_child(b_mix).expect("mix_bar");
            let b_chk = ctx.window.tree.first_child(r_chk).expect("b_chk");
            let chk_icon = ctx.window.tree.first_child(b_chk).expect("chk_icon");
            (b_un, b_mix, mix_bar, b_chk, chk_icon)
        };

        headless.step_window(win, 16.0).expect("step");
        let img = headless.readback(win).expect("readback");
        let w = headless.window(win).expect("window");

        let gu = w.tree.geometry(b_un).expect("gu");
        let gm = w.tree.geometry(b_mix).expect("gm");
        let gc = w.tree.geometry(b_chk).expect("gc");
        assert_eq!(gu.device_rect.width(), gm.device_rect.width(), "dpr={dpr}");
        assert_eq!(
            gu.device_rect.height(),
            gm.device_rect.height(),
            "dpr={dpr}"
        );
        assert_eq!(gu.device_rect.width(), gc.device_rect.width(), "dpr={dpr}");
        assert_eq!(
            gu.device_rect.height(),
            gc.device_rect.height(),
            "dpr={dpr}"
        );

        let gb = w.tree.geometry(mix_bar).expect("gb");
        let m_top = gb.physical_rect.origin.y.value() - gm.physical_rect.origin.y.value();
        let m_bot = (gm.physical_rect.origin.y.value() + gm.physical_rect.size.height.value())
            - (gb.physical_rect.origin.y.value() + gb.physical_rect.size.height.value());
        let m_left = gb.physical_rect.origin.x.value() - gm.physical_rect.origin.x.value();
        let m_right = (gm.physical_rect.origin.x.value() + gm.physical_rect.size.width.value())
            - (gb.physical_rect.origin.x.value() + gb.physical_rect.size.width.value());
        assert!(
            (m_top - m_bot).abs() < 0.01 && (m_left - m_right).abs() < 0.01,
            "dpr={dpr}: mixed bar layout off-center top={m_top} bot={m_bot} left={m_left} right={m_right}"
        );

        let gi = w.tree.geometry(chk_icon).expect("gi");
        let c_top = gi.physical_rect.origin.y.value() - gc.physical_rect.origin.y.value();
        let c_bot = (gc.physical_rect.origin.y.value() + gc.physical_rect.size.height.value())
            - (gi.physical_rect.origin.y.value() + gi.physical_rect.size.height.value());
        let c_left = gi.physical_rect.origin.x.value() - gc.physical_rect.origin.x.value();
        let c_right = (gc.physical_rect.origin.x.value() + gc.physical_rect.size.width.value())
            - (gi.physical_rect.origin.x.value() + gi.physical_rect.size.width.value());
        assert!(
            (c_top - c_bot).abs() < 0.01 && (c_left - c_right).abs() < 0.01,
            "dpr={dpr}: check icon container off-center top={c_top} bot={c_bot} left={c_left} right={c_right}"
        );

        let mx0 = gm.device_rect.x0.0 as u32;
        let mx1 = (gm.device_rect.x1.0 - 1) as u32;
        let my0 = gm.device_rect.y0.0 as u32;
        let my1 = (gm.device_rect.y1.0 - 1) as u32;
        let mut bar_top = u32::MAX;
        let mut bar_bot = 0u32;
        let mut bar_left = u32::MAX;
        let mut bar_right = 0u32;
        for y in my0..=my1 {
            for x in mx0..=mx1 {
                if img.pixel_at(x, y)[0] < 120 {
                    bar_top = bar_top.min(y);
                    bar_bot = bar_bot.max(y);
                    bar_left = bar_left.min(x);
                    bar_right = bar_right.max(x);
                }
            }
        }
        assert_eq!(
            bar_top - my0,
            my1 - bar_bot,
            "dpr={dpr}: rendered mixed '-' vertical margins top={} bot={}",
            bar_top - my0,
            my1 - bar_bot
        );
        assert_eq!(
            bar_left - mx0,
            mx1 - bar_right,
            "dpr={dpr}: rendered mixed '-' horizontal margins left={} right={}",
            bar_left - mx0,
            mx1 - bar_right
        );

        let cx0 = gc.device_rect.x0.0 as u32;
        let cx1 = (gc.device_rect.x1.0 - 1) as u32;
        let cy0 = gc.device_rect.y0.0 as u32;
        let cy1 = (gc.device_rect.y1.0 - 1) as u32;
        let mut chk_top = u32::MAX;
        let mut chk_bot = 0u32;
        let mut chk_left = u32::MAX;
        let mut chk_right = 0u32;
        for y in cy0..=cy1 {
            for x in cx0..=cx1 {
                if img.pixel_at(x, y)[0] < 170 {
                    chk_top = chk_top.min(y);
                    chk_bot = chk_bot.max(y);
                    chk_left = chk_left.min(x);
                    chk_right = chk_right.max(x);
                }
            }
        }
        let chk_cy = (chk_top + chk_bot) as f32 * 0.5;
        let box_cy = (cy0 + cy1) as f32 * 0.5;
        let chk_cx = (chk_left + chk_right) as f32 * 0.5;
        let box_cx = (cx0 + cx1) as f32 * 0.5;
        assert!(
            (chk_cy - box_cy).abs() <= 0.75 && (chk_cx - box_cx).abs() <= 0.75,
            "dpr={dpr}: rendered check center ({chk_cx},{chk_cy}) vs box center ({box_cx},{box_cy})"
        );
    }

    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "label-hover-press",
            LogicalSize::new(px(460.0), px(180.0)),
            ScaleFactor::new(1.25),
        )
        .expect("window");

    let chk_clicks = Arc::new(AtomicUsize::new(0));
    let sw_clicks = Arc::new(AtomicUsize::new(0));
    let rad_clicks = Arc::new(AtomicUsize::new(0));

    let (chk_box, chk_lbl, sw_track, sw_lbl, rad_outer, rad_lbl) = {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let c1 = Arc::clone(&chk_clicks);
        let chk_row = Checkbox::new("Check Label Target", CheckState::Unchecked).mount_with(
            &mut ctx,
            root,
            move || {
                c1.fetch_add(1, Ordering::SeqCst);
            },
        );
        let chk_box = ctx.window.tree.first_child(chk_row).expect("chk_box");
        let chk_lbl = ctx.window.tree.next_sibling(chk_box).expect("chk_lbl");

        let c2 = Arc::clone(&sw_clicks);
        let (sw_row, _) =
            Switch::new(false)
                .label("Switch Label Target")
                .mount_with(&mut ctx, root, move || {
                    c2.fetch_add(1, Ordering::SeqCst);
                });
        let sw_track = ctx.window.tree.first_child(sw_row).expect("sw_track");
        let sw_lbl = ctx.window.tree.next_sibling(sw_track).expect("sw_lbl");

        let c3 = Arc::clone(&rad_clicks);
        let (_, rad_rows) = RadioGroup::new(
            vec![
                RadioOption::new("a", "Radio Label Target"),
                RadioOption::new("b", "Other"),
            ],
            1,
        )
        .mount_with(&mut ctx, root, move |_| {
            c3.fetch_add(1, Ordering::SeqCst);
        });
        let rad_outer = ctx.window.tree.first_child(rad_rows[0]).expect("rad_outer");
        let rad_lbl = ctx.window.tree.next_sibling(rad_outer).expect("rad_lbl");
        (chk_box, chk_lbl, sw_track, sw_lbl, rad_outer, rad_lbl)
    };

    headless.step_window(win, 16.0).expect("initial");

    for (name, indicator, label, counter) in [
        ("checkbox", chk_box, chk_lbl, &chk_clicks),
        ("switch", sw_track, sw_lbl, &sw_clicks),
        ("radio", rad_outer, rad_lbl, &rad_clicks),
    ] {
        let (lbl_pt, ind_pt) = {
            let w = headless.window(win).expect("w");
            (
                w.tree.geometry(label).expect("lg").world_rect.center(),
                w.tree.geometry(indicator).expect("ig").world_rect.center(),
            )
        };
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(lbl_pt.x, lbl_pt.y),
                modifiers: Modifiers::empty(),
            },
        );
        headless.step_window(win, 16.0).expect("hover start");
        headless.step_window(win, 140.0).expect("hover settle");
        {
            let w = headless.window(win).expect("w");
            let hovered_border = w
                .timeline
                .node_motion(indicator)
                .border_color
                .expect("indicator border motion on label hover");
            let rest_border = w
                .state_styles
                .get(&indicator)
                .expect("state style")
                .rest
                .border_color
                .expect("rest border");
            assert_ne!(
                hovered_border.to_srgb_u8(),
                rest_border.to_srgb_u8(),
                "{name}: hovering label must animate indicator border"
            );
        }

        headless.inject_input(
            win,
            InputKind::PointerDown {
                position: LogicalPoint::new(lbl_pt.x, lbl_pt.y),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        headless.step_window(win, 16.0).expect("press start");
        headless.step_window(win, 90.0).expect("press settle");
        {
            let w = headless.window(win).expect("w");
            let scale = w.timeline.node_motion(indicator).scale.x;
            assert!(
                scale < 0.99,
                "{name}: pressing label must compress indicator scale, got {scale}"
            );
        }

        headless.inject_input(
            win,
            InputKind::PointerUp {
                position: LogicalPoint::new(ind_pt.x, ind_pt.y),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        headless.step_window(win, 16.0).expect("release");
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "{name}: pressing on label and releasing on indicator must trigger click"
        );
    }
}
