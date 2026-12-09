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

fn render_obsidian_panel_scene(backend: HeadlessBackend, appearance: Appearance) -> RgbaImage {
    let mut headless = HeadlessApp::new(backend);
    let win = headless
        .create_window(
            "visual-parity",
            LogicalSize::new(px(460.0), px(280.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::from_config(ThemeConfig {
        appearance,
        ..Default::default()
    });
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
fn obsidian_glass_panel_cpu_vs_wgpu_parity_dark_and_light() {
    for appearance in [Appearance::Dark, Appearance::Light] {
        let cpu = render_obsidian_panel_scene(HeadlessBackend::CpuReference, appearance);
        let gpu = render_obsidian_panel_scene(HeadlessBackend::WgpuAuto, appearance);

        let diff = cpu.diff(&gpu, 10).expect("diff");
        let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
        assert!(
            ratio < 0.08,
            "{appearance:?}: cpu vs gpu visual parity exceeded threshold: {diff:?}"
        );
        if appearance == Appearance::Dark {
            let max_patch = |cx: u32, cy: u32| -> f32 {
                let mut best = 0.0f32;
                for dy in 0..=3 {
                    for dx in 0..=3 {
                        best = best.max(luma_at(&gpu, cx + dx, cy + dy));
                    }
                }
                best
            };
            let tl = max_patch(14, 14);
            let tr = max_patch(240, 14);
            assert!(
                tl > tr + 15.0,
                "120deg TL corner ({tl}) must shine brighter than TR ({tr})"
            );
        }
    }
}
