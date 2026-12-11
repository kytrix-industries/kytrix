use ui::{
    chart::{BarInstance, ChartContent, PolylineLayer},
    color::Color,
    headless::{HeadlessApp, HeadlessBackend},
    kit::context::UiContext,
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{BorderStyle, GradientKind, GradientStyle, LayoutStyle, ShadowStyle, VisualStyle},
    text::shaper::{TextAlign, TextStyle},
    theme::{Theme, ThemeConfig},
    tree::WindowId,
};

fn main() {
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "Kytrix Financial Terminal Demo",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("create demo window");

    build_financial_terminal(&mut headless, win);

    for tick in 0..5 {
        let outcome = headless.step_window(win, 16.666).expect("step frame");
        if tick == 0 {
            println!(
                "Frame {} rendered via {} in {} us | draw_calls={} quads={} glyphs={} chart_tris={}",
                outcome.frame_index,
                outcome.render_stats.backend_name,
                outcome.render_stats.frame_time_us,
                outcome.render_stats.draw_calls,
                outcome.render_stats.solid_quads + outcome.render_stats.effect_quads,
                outcome.render_stats.glyph_quads,
                outcome.render_stats.chart_triangles,
            );
        }
    }
}

fn build_financial_terminal(headless: &mut HeadlessApp, win: WindowId) {
    let theme = Theme::from_config(ThemeConfig::default());
    let w = headless.window_mut(win).expect("window");
    let mut ctx = UiContext::new(w, theme);
    ctx.window.set_clear_color(Color::hex(0x0B0F17));
    let root = ctx.root();
    ctx.set_layout_style(
        root,
        LayoutStyle::default()
            .column()
            .fill()
            .padding(LogicalEdges::all(px(16.0)))
            .gap(px(12.0), px(12.0)),
    );

    let header = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .height(px(48.0))
            .width_percent(1.0)
            .padding(LogicalEdges::xy(px(16.0), px(10.0)))
            .gap(px(16.0), px(0.0)),
        VisualStyle {
            background: Color::hex(0x111827),
            gradient: Some(GradientStyle {
                kind: GradientKind::Horizontal,
                start: Color::hex(0x111827),
                end: Color::hex(0x172033),
            }),
            border: BorderStyle {
                width: px(1.0),
                color: Color::hex(0x1F2937),
            },
            corner_radius: CornerRadii::all(px(8.0)),
            shadow: Some(ShadowStyle {
                offset: LogicalPoint::new(px(0.0), px(4.0)),
                blur: px(12.0),
                spread: px(0.0),
                color: Color::rgba8(0, 0, 0, 120),
            }),
            ..Default::default()
        },
    );

    ctx.mount_text_styled(
        header,
        "BTC/USDT 永续合约  64,231.85  +2.41%",
        TextStyle::default()
            .with_size(px(18.0))
            .with_weight(600)
            .with_color(Color::hex(0xF3F4F6))
            .with_tabular_nums(true),
        LayoutStyle::default().flex_grow(1.0),
    );

    let body = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .width_percent(1.0)
            .gap(px(12.0), px(0.0)),
        VisualStyle::default(),
    );

    let chart_card = ctx.mount_box(
        body,
        LayoutStyle::default()
            .column()
            .flex_grow(2.0)
            .height_percent(1.0)
            .padding(LogicalEdges::all(px(12.0))),
        VisualStyle {
            background: Color::hex(0x111827),
            border: BorderStyle {
                width: px(1.0),
                color: Color::hex(0x1F2937),
            },
            corner_radius: CornerRadii::all(px(8.0)),
            ..Default::default()
        },
    );

    let mut chart = ChartContent::new();
    let mut candles = Vec::with_capacity(48);
    let mut ema_pts = Vec::with_capacity(48);
    let mut price = 320.0f32;
    for i in 0..48 {
        let x = 24.0 + i as f32 * 15.0;
        let delta = ((i as f32 * 0.45).sin() * 22.0) + ((i as f32 * 0.17).cos() * 14.0);
        let open = price;
        let close = (price + delta * 0.4).clamp(110.0, 480.0);
        let high = open.min(close) - 18.0;
        let low = open.max(close) + 18.0;
        let up = close < open;
        let col = if up {
            Color::hex(0x10B981)
        } else {
            Color::hex(0xEF4444)
        };
        candles.push(BarInstance::candle(x, 9.0, open, close, high, low, col));
        ema_pts.push(LogicalPoint::new(px(x), px((open + close) * 0.5)));
        price = close;
    }
    chart.push_bars(candles);
    chart.push_polyline(PolylineLayer::new(ema_pts, px(2.0), Color::hex(0x38BDF8)));
    ctx.mount_chart(chart_card, chart, LayoutStyle::default().fill());

    let book_card = ctx.mount_box(
        body,
        LayoutStyle::default()
            .column()
            .width(px(340.0))
            .height_percent(1.0)
            .padding(LogicalEdges::all(px(12.0)))
            .gap(px(0.0), px(4.0)),
        VisualStyle {
            background: Color::hex(0x111827),
            border: BorderStyle {
                width: px(1.0),
                color: Color::hex(0x1F2937),
            },
            corner_radius: CornerRadii::all(px(8.0)),
            ..Default::default()
        },
    );

    for row in 0..24 {
        let is_ask = row < 12;
        let row_box = ctx.mount_box(
            book_card,
            LayoutStyle::default()
                .row()
                .height(px(20.0))
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(6.0), px(2.0))),
            VisualStyle {
                background: if is_ask {
                    Color::rgba8(239, 68, 68, 22)
                } else {
                    Color::rgba8(16, 185, 129, 22)
                },
                corner_radius: CornerRadii::all(px(3.0)),
                ..Default::default()
            },
        );

        let p_val = 64230.0 + f64::from(12 - row) * 0.5;
        ctx.mount_text_styled(
            row_box,
            format!("{p_val:.2}"),
            TextStyle::default()
                .with_size(px(12.0))
                .with_color(if is_ask {
                    Color::hex(0xF87171)
                } else {
                    Color::hex(0x34D399)
                })
                .with_tabular_nums(true),
            LayoutStyle::default().flex_grow(1.0),
        );

        let qty = 0.25 + (row as f64 * 0.37) % 4.5;
        ctx.mount_text_styled(
            row_box,
            format!("{qty:.4}"),
            TextStyle::default()
                .with_size(px(12.0))
                .with_color(Color::hex(0x9CA3AF))
                .with_align(TextAlign::End)
                .with_tabular_nums(true),
            LayoutStyle::default().width(px(80.0)),
        );
    }
}
