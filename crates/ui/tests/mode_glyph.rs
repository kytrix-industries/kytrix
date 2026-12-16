use std::sync::Arc;

use accesskit::{NodeId as A11yNodeId, TreeId};
use accesskit_consumer::Tree as A11yTree;
use ui::{
    chart::{BarInstance, ChartLayer},
    finance::mode_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{MarketColorScheme, Theme, ThemeConfig},
};

const ALL_KINDS: [MarketModeGlyphKind; 5] = [
    MarketModeGlyphKind::OrderBookBoth,
    MarketModeGlyphKind::StreamUnified,
    MarketModeGlyphKind::StreamSplit,
    MarketModeGlyphKind::UpOnly,
    MarketModeGlyphKind::DownOnly,
];

const Y_RANGES: [(f32, f32); 4] = [(1.0, 3.0), (5.0, 7.0), (9.0, 11.0), (13.0, 15.0)];

fn assert_eq_bound<T: Eq>(_: T) {}

fn clone_value<T: Clone>(value: &T) -> T {
    value.clone()
}

fn expected_bars(
    theme: &Theme,
    kind: MarketModeGlyphKind,
    active: bool,
) -> Vec<(f32, f32, f32, f32, ui::color::Color)> {
    let alpha = if active { 1.0 } else { 0.65 };
    let up = theme.market_color(true).with_opacity(alpha);
    let down = theme.market_color(false).with_opacity(alpha);
    let neutral = if active {
        theme.palette.text_secondary
    } else {
        theme.palette.text_dim
    };
    let ((lx, lw), (rx, rw)) = match kind {
        MarketModeGlyphKind::StreamSplit => ((4.0, 6.0), (12.0, 6.0)),
        _ => ((3.5, 5.0), (11.5, 7.0)),
    };
    let mut out = Vec::with_capacity(8);
    for (row, &(y0, y1)) in Y_RANGES.iter().enumerate() {
        let (l_col, r_col) = match kind {
            MarketModeGlyphKind::OrderBookBoth => (if row < 2 { down } else { up }, neutral),
            MarketModeGlyphKind::StreamUnified => (if row % 2 == 0 { up } else { down }, neutral),
            MarketModeGlyphKind::StreamSplit => (up, down),
            MarketModeGlyphKind::UpOnly => (up, neutral),
            MarketModeGlyphKind::DownOnly => (down, neutral),
        };
        out.push((lx, lw, y0, y1, l_col));
        out.push((rx, rw, y0, y1, r_col));
    }
    out
}

fn assert_bars_match(bars: &[BarInstance], theme: &Theme, kind: MarketModeGlyphKind, active: bool) {
    let expected = expected_bars(theme, kind, active);
    assert_eq!(bars.len(), expected.len());
    for (bar, (xc, w, y0, y1, col)) in bars.iter().zip(expected) {
        assert!((bar.x_center - xc).abs() < 1e-5, "{kind:?} x_center");
        assert!((bar.body_width - w).abs() < 1e-5, "{kind:?} width");
        assert!((bar.open_y - y0).abs() < 1e-5, "{kind:?} open_y");
        assert!((bar.close_y - y1).abs() < 1e-5, "{kind:?} close_y");
        assert_eq!(bar.body_color, col, "{kind:?} color");
    }
}

#[test]
fn mode_glyph_derived_traits_all_variants_geometry_a11y_and_sync() {
    for (i, &kind) in ALL_KINDS.iter().enumerate() {
        let cloned = clone_value(&kind);
        let copied: MarketModeGlyphKind = kind;
        assert_eq!(kind, cloned);
        assert_eq!(kind, copied);
        assert_eq_bound(kind);
        assert!(!format!("{kind:?}").is_empty());
        let other = ALL_KINDS[(i + 1) % ALL_KINDS.len()];
        assert_ne!(kind, other);

        let glyph = MarketModeGlyph::new(kind).active(i % 2 == 0);
        let glyph_cloned = clone_value(&glyph);
        let glyph_copied: MarketModeGlyph = glyph;
        assert_eq!(format!("{glyph:?}"), format!("{glyph_cloned:?}"));
        assert_eq!(format!("{glyph:?}"), format!("{glyph_copied:?}"));
    }

    let intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
    });

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "mode-glyph-test",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    let (container_node, mut handles) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&intl));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let container = ctx.mount_box(root, LayoutStyle::default().row(), VisualStyle::default());
        ctx.set_a11y(container, accesskit::Role::Group, "glyph-host", None);

        let mut list: Vec<MarketModeGlyphHandle> = Vec::with_capacity(ALL_KINDS.len());
        for &kind in &ALL_KINDS {
            let h = MarketModeGlyph::new(kind)
                .active(true)
                .mount(&mut ctx, container);
            let h_cloned = clone_value(&h);
            let h_copied: MarketModeGlyphHandle = h;
            assert_eq!(h.node(), h_cloned.node());
            assert_eq!(h.kind(), h_copied.kind());
            assert_eq!(h.active(), h_copied.active());
            assert!(!format!("{h:?}").is_empty());
            list.push(h);
        }
        (container, list)
    };

    app.step_window(win, 16.0).expect("layout");
    app.activate_a11y(win);
    let a11y_tree = A11yTree::new(app.take_a11y_update(win).expect("a11y update"), true);

    {
        let w = app.window(win).expect("win");
        assert!(w.chart_content(container_node).is_none());
        assert!(
            a11y_tree
                .state()
                .node_by_tree_local_id(A11yNodeId(container_node.to_bits() + 1), TreeId::ROOT)
                .is_some()
        );

        for (idx, h) in handles.iter().enumerate() {
            let expected_kind = ALL_KINDS[idx];
            assert_eq!(h.kind(), expected_kind);
            assert!(h.active());
            let rect = w.node_screen_rect(h.node());
            assert_eq!(rect.size.width, px(16.0));
            assert_eq!(rect.size.height, px(16.0));
            assert!(w.is_pointer_transparent(h.node()));
            assert!(
                a11y_tree
                    .state()
                    .node_by_tree_local_id(A11yNodeId(h.node().to_bits() + 1), TreeId::ROOT)
                    .is_none()
            );
            let chart = w.chart_content(h.node()).expect("chart content");
            assert_eq!(chart.layers.len(), 1);
            let ChartLayer::Bars(bars) = &chart.layers[0] else {
                panic!("expected ChartLayer::Bars");
            };
            assert_bars_match(bars, &intl, expected_kind, true);
        }
    }

    {
        let w = app.window_mut(win).expect("win");
        for h in &mut handles {
            assert!(h.sync(w, &asia, true));
            assert!(h.active());
            let chart = w.chart_content(h.node()).expect("chart content");
            let ChartLayer::Bars(bars) = &chart.layers[0] else {
                panic!("expected ChartLayer::Bars");
            };
            assert_bars_match(bars, &asia, h.kind(), true);
        }

        for h in &mut handles {
            assert!(h.sync(w, &intl, false));
            assert!(!h.active());
            let chart = w.chart_content(h.node()).expect("chart content");
            let ChartLayer::Bars(bars) = &chart.layers[0] else {
                panic!("expected ChartLayer::Bars");
            };
            assert_bars_match(bars, &intl, h.kind(), false);
        }

        for h in &mut handles {
            assert!(h.sync(w, &asia, false));
            assert!(!h.active());
            let chart = w.chart_content(h.node()).expect("chart content");
            let ChartLayer::Bars(bars) = &chart.layers[0] else {
                panic!("expected ChartLayer::Bars");
            };
            assert_bars_match(bars, &asia, h.kind(), false);
        }

        let dead = handles[0].node();
        w.remove_node(dead);
        assert!(!handles[0].sync(w, &intl, true));
    }
}
