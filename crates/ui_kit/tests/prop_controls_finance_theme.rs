use std::{cell::Cell, rc::Rc, sync::Arc};

use proptest::prelude::*;
use ui_core::{
    color::Color,
    event::{KeyCode, Modifiers},
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
};
use ui_kit::{
    controls::{
        button::{ButtonTone, SegmentedControl, SegmentedOption},
        markdown::MarkdownView,
        overlay::Dialog,
        select::{Select, SelectOption},
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, Switch},
        virtual_list::VirtualListModel,
    },
    finance::{
        data_grid::DataGridModel,
        gauge::ArcGauge,
        plot_frame::{PlotRect, compute_nice_scale},
        treemap::compute_treemap_layout,
    },
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    theme::{
        Density, MarketColorScheme, Theme, ThemeConfig, blend_over, relative_luminance,
        wcag_contrast_ratio,
    },
};

fn any_f64() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<f64>(),
        Just(0.0f64),
        Just(-0.0f64),
        Just(-0.0001f64),
        Just(0.0001f64),
        Just(999.999f64),
        Just(999_999.999f64),
        Just(1e17f64),
        Just(1e17f64 + 16.0),
        Just(1e39f64),
        Just(1e308f64),
        Just(-1e308f64),
        Just(f64::NAN),
        Just(f64::INFINITY),
        Just(f64::NEG_INFINITY),
    ]
}

#[test]
fn markdown_adversarial_nesting_and_nested_lists_preserve_text() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "md-prop",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let deep_emph = format!("{}PAYLOAD{}", "**".repeat(120), "**".repeat(120));
    let deep_quote = format!("{}QUOTE_LEAF", "> ".repeat(60));
    let nested_list = "- outer\n  - inner\n\n- loose_a\n\n  loose_b";
    {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        MarkdownView::new(&deep_emph).mount(&mut ctx, root);
        MarkdownView::new(&deep_quote).mount(&mut ctx, root);
        MarkdownView::new(nested_list).mount(&mut ctx, root);
    }
    app.step_window(win, 16.0).unwrap();
    let texts: String = dump_dom_nodes(app.window(win).unwrap())
        .into_iter()
        .filter_map(|n| n.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(texts.contains("PAYLOAD"));
    assert!(texts.contains("QUOTE_LEAF"));
    assert!(texts.contains("outer") && texts.contains("inner"));
    assert!(texts.contains("loose_a") && texts.contains("loose_b"));
}

#[test]
fn selection_controls_usize_max_dialog_trap_and_toggle_dpr_invariants() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "ctrl-prop",
            LogicalSize::new(px(500.0), px(400.0)),
            ScaleFactor::new(1.25),
        )
        .unwrap();
    let picked = Rc::new(Cell::new(0usize));
    let confirmed = Rc::new(Cell::new(0usize));
    let p1 = Rc::clone(&picked);
    let p2 = Rc::clone(&picked);
    let c1 = Rc::clone(&confirmed);

    let (tab_first, seg_first, sel_trig, modal_root) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let tnodes = TabBar::new(
            vec![TabItem::new("a", "A"), TabItem::new("b", "B")],
            usize::MAX,
        )
        .mount_with(&mut ctx, root, move |i| p1.set(i + 1))
        .tabs()
        .to_vec();
        let snodes = SegmentedControl::new(
            vec![
                SegmentedOption::new("x", "X"),
                SegmentedOption::new("y", "Y"),
            ],
            usize::MAX,
        )
        .mount_with(&mut ctx, root, move |i| p2.set(i + 10))
        .buttons()
        .to_vec();
        let st = Select::new(
            vec![SelectOption::new("long", "L".repeat(200))],
            Some(usize::MAX),
        )
        .width(px(120.0))
        .mount(&mut ctx, root);
        Checkbox::new("Opt", CheckState::Checked).mount_with(&mut ctx, root, || {});
        Switch::new(true)
            .label("Live")
            .mount_with(&mut ctx, root, || {});
        let win_root = ctx.root();
        let (scrim, _, _) = Dialog::new("Confirm")
            .confirm_label("Delete", ButtonTone::Danger)
            .mount_with(
                &mut ctx,
                win_root,
                move || c1.set(c1.get() + 1),
                || {},
                None,
            );
        let modal = ctx.window.tree.first_child(scrim).unwrap();
        (tnodes[0], snodes[0], st, modal)
    };
    app.step_window(win, 16.0).unwrap();
    let sel_w = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sel_trig)
        .unwrap()
        .world_rect
        .size
        .width
        .0;
    assert!(sel_w <= 122.0);
    assert_eq!(
        app.window(win).unwrap().interaction.focus.active_trap(),
        Some(modal_root)
    );
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    assert_eq!(confirmed.get(), 0);
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.set_trap(None);
        w.interaction.focus.focus(&w.tree, tab_first, true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    assert!(picked.get() > 0);
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, seg_first, true);
    }
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    assert!(picked.get() >= 10);
}

#[test]
fn theme_contrast_floors_and_monochrome_icon_white_matte_proof() {
    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        for density in [Density::Compact, Density::Balanced, Density::Comfortable] {
            let theme = Theme::from_config(ThemeConfig {
                market_scheme: scheme,
                density,
                reduce_motion: false,
            });
            let p = theme.palette;
            assert!(wcag_contrast_ratio(p.text_primary, p.canvas) >= 7.0);
            assert!(wcag_contrast_ratio(p.text_primary, p.content) >= 7.0);
            assert!(wcag_contrast_ratio(p.text_secondary, p.canvas) >= 4.0);
            assert!(wcag_contrast_ratio(p.on_accent, p.accent) >= 4.5);
        }
    }
    for &name in IconName::ALL {
        let img = Icon::new(name).size(px(16.0)).rasterize(ScaleFactor::ONE);
        for px_rgba in img.pixels.as_chunks::<4>().0 {
            let a = px_rgba[3];
            if a > 0 {
                assert!(px_rgba[0].abs_diff(a) <= 1);
                assert!(px_rgba[1].abs_diff(a) <= 1);
                assert!(px_rgba[2].abs_diff(a) <= 1);
            } else {
                assert_eq!(*px_rgba, [0, 0, 0, 0]);
            }
        }
    }

    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "gauge",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let theme = Theme::dark();
    let bands = [theme.palette.danger; 5];
    let g_nan = ArcGauge::new(50, "N", px(f32::NAN), px(f32::NAN), bands);
    let w = app.window_mut(win).unwrap();
    let ctx = UiContext::new(w, Arc::clone(&theme));
    assert!(g_nan.build_chart(&ctx).layers.is_empty());
}

proptest! {
    #[test]
    fn prop_compute_nice_scale_formal_invariants(
        lo in any_f64(),
        hi in any_f64(),
        max_ticks in 0usize..50usize,
    ) {
        let sc = compute_nice_scale(lo, hi, max_ticks);
        prop_assert!(sc.min.is_finite() && sc.max.is_finite() && sc.step.is_finite());
        prop_assert!(sc.step > 0.0 && sc.min < sc.max);
        prop_assert!(!sc.ticks.is_empty() && sc.ticks.len() <= 24);
        for w in sc.ticks.windows(2) {
            prop_assert!(w[0].is_finite() && w[1].is_finite() && w[0] < w[1]);
        }
        if lo.is_finite() && hi.is_finite() && lo.abs() <= 1e150 && hi.abs() <= 1e150 {
            let (a, b) = (lo.min(hi), lo.max(hi));
            prop_assert!(sc.min <= a + sc.step * 1e-6);
            prop_assert!(sc.max >= b - sc.step * 1e-6);
        }
    }

    #[test]
    fn prop_plot_rect_mapping_safe(
        val in any_f64(),
        lo in any_f64(),
        hi in any_f64(),
        lx in prop_oneof![-50.0f32..300.0f32, Just(f32::NAN), Just(f32::INFINITY)],
        count in 0usize..64usize,
    ) {
        let pr = PlotRect::new(10.0, 20.0, 200.0, 100.0);
        let y = pr.value_to_y(val, lo, hi);
        prop_assert!(y.is_finite() && y >= pr.y - 1e-4 && y <= pr.y + pr.height + 1e-4);
        let idx = pr.x_to_index(lx, count);
        if count == 0 || !lx.is_finite() || lx < pr.x || lx > pr.x + pr.width {
            prop_assert_eq!(idx, None);
        } else {
            prop_assert!(idx.is_some_and(|i| i < count));
        }
    }

    #[test]
    fn prop_treemap_partition_containment_and_non_overlap(
        weights in prop::collection::vec(
            prop_oneof![
                0.001f64..1000.0f64,
                Just(0.0f64),
                Just(-5.0f64),
                Just(f64::NAN),
                Just(1e308f64),
            ],
            0..32,
        ),
        bw in 0.0f32..500.0f32,
        bh in 0.0f32..500.0f32,
        gutter in -5.0f32..20.0f32,
    ) {
        let bounds = LogicalRect::new(px(10.0), px(20.0), px(bw), px(bh));
        let tiles = compute_treemap_layout(&weights, bounds, gutter);
        let expected_pos = weights.iter().filter(|w| w.is_finite() && **w > 0.0).count();
        if !(bw > 1.0 && bh > 1.0) || expected_pos == 0 {
            prop_assert!(tiles.is_empty());
        } else {
            prop_assert_eq!(tiles.len(), expected_pos);
            for t in &tiles {
                let r = t.rect;
                prop_assert!(r.is_finite());
                prop_assert!(r.size.width.0 >= 0.0 && r.size.height.0 >= 0.0);
                prop_assert!(r.origin.x.0 >= bounds.origin.x.0 - 1e-3);
                prop_assert!(r.origin.y.0 >= bounds.origin.y.0 - 1e-3);
                prop_assert!(r.right().0 <= bounds.right().0 + 1e-2);
                prop_assert!(r.bottom().0 <= bounds.bottom().0 + 1e-2);
            }
            for i in 0..tiles.len() {
                for j in (i + 1)..tiles.len() {
                    let (a, b) = (tiles[i].rect, tiles[j].rect);
                    let overlap_x = a.origin.x.0 + 1e-2 < b.right().0 && a.right().0 > b.origin.x.0 + 1e-2;
                    let overlap_y = a.origin.y.0 + 1e-2 < b.bottom().0 && a.bottom().0 > b.origin.y.0 + 1e-2;
                    prop_assert!(!(overlap_x && overlap_y), "treemap overlap: {a:?} vs {b:?}");
                }
            }
        }
    }

    #[test]
    fn prop_formatters_no_neg_zero_no_spillover_and_finite_safe(
        v in any_f64(),
        decimals in 0usize..24usize,
        signed in any::<bool>(),
    ) {
        let p = format_price(v, decimals);
        let d = format_signed_delta(v, decimals);
        let pct = format_percent(v, decimals, signed);
        let vol = format_compact_volume(v);
        if !v.is_finite() {
            prop_assert_eq!(p.as_str(), "--");
            prop_assert_eq!(d.as_str(), "--");
            prop_assert_eq!(pct.as_str(), "--");
            prop_assert_eq!(vol.as_str(), "--");
        } else {
            for s in [&p, &d, &pct, &vol] {
                let stripped = s.as_str().trim_end_matches(['%', 'K', 'M', 'B', 'T']);
                let all_zero = stripped
                    .trim_start_matches(['+', '-'])
                    .chars()
                    .all(|c| c == '0' || c == '.' || c == ',');
                if all_zero {
                    prop_assert!(!s.starts_with('-'), "negative zero emitted: {s}");
                    prop_assert!(!s.starts_with('+'), "positive zero emitted: {s}");
                }
            }
            if v.abs() < 1e12 {
                prop_assert!(!vol.starts_with("1000.00") && !vol.starts_with("-1000.00"), "tier spillover: {vol}");
            }
        }
    }

    #[test]
    fn prop_theme_contrast_and_blend_over_invariants(
        r1 in any::<f32>(),
        g1 in any::<f32>(),
        b1 in any::<f32>(),
        a1 in any::<f32>(),
        r2 in 0.0f32..=1.0f32,
        g2 in 0.0f32..=1.0f32,
        b2 in 0.0f32..=1.0f32,
    ) {
        let c1 = Color::srgb(r1, g1, b1, a1);
        let c2 = Color::srgb(r2, g2, b2, 1.0);
        let lum1 = relative_luminance(c1);
        let lum2 = relative_luminance(c2);
        prop_assert!(lum1.is_finite() && (0.0..=1.0).contains(&lum1));
        prop_assert!(lum2.is_finite() && (0.0..=1.0).contains(&lum2));
        let cr = wcag_contrast_ratio(c1, c2);
        prop_assert!(cr.is_finite() && (1.0..=21.0 + 1e-4).contains(&cr));
        prop_assert!((wcag_contrast_ratio(c2, c2) - 1.0).abs() < 1e-5);
        let c1_op = Color::srgb(r1.clamp(0.0, 1.0), g1.clamp(0.0, 1.0), b1.clamp(0.0, 1.0), 1.0);
        if r1.is_finite() && g1.is_finite() && b1.is_finite() {
            prop_assert!((wcag_contrast_ratio(c1_op, c2) - wcag_contrast_ratio(c2, c1_op)).abs() < 1e-4);
        }
        let bl = blend_over(c1, c2).to_premul_linear();
        prop_assert!(bl.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn prop_virtual_list_and_data_grid_models_nan_safe(
        delta in prop_oneof![-1e5f32..1e5f32, Just(f32::NAN), Just(f32::INFINITY)],
        count in 0usize..2000usize,
    ) {
        let mut vl = VirtualListModel::uniform(count, px(24.0), px(200.0));
        let _ = vl.scroll_by(delta);
        prop_assert!(vl.scroll_y.is_finite() && vl.scroll_y.0 >= 0.0);
        let vr = vl.visible_range();
        prop_assert!(vr.start <= vr.end && vr.end <= count);

        let mut dg = DataGridModel::uniform(count, px(24.0), px(200.0));
        dg.scroll_to(px(delta));
        prop_assert!(dg.scroll_y.is_finite() && dg.scroll_y.0 >= 0.0);
        let dr = dg.visible_range();
        prop_assert!(dr.start <= dr.end && dr.end <= count);
    }
}
