use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
    sync::Arc,
};

use proptest::prelude::*;
use ui::{
    color::Color,
    controls::{
        button::{ButtonTone, SegmentedControl, SegmentedOption},
        markdown::MarkdownView,
        overlay::ConfirmDialog,
        select::{MultiCombobox, MultiSelect, Select, SelectOption},
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, Switch},
        virtual_list::VirtualListModel,
    },
    event::{KeyCode, Modifiers},
    finance::{
        data_grid::DataGridModel,
        gauge::ArcGauge,
        plot_frame::{PlotRect, compute_nice_scale},
        treemap::{
            MIN_TITLE_FS, TILE_PAD_X, TILE_PAD_Y, TREEMAP_GUTTER, TreemapItem, TreemapTone,
            compute_treemap_layout, compute_treemap_layout_into, fit_treemap_top_k,
        },
    },
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    style::{FontFamilyRole, LayoutStyle},
    text::shaper::{TextOverflow, TextShaper, TextStyle, TextWrap},
    theme::{
        MarketColorScheme, Theme, ThemeConfig, blend_over, relative_luminance, wcag_contrast_ratio,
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
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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

    let (tab_first, seg_first, sel_trig, _modal_root) = {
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
        .mount(&mut ctx, root)
        .root();
        Checkbox::new("Opt", CheckState::Checked).mount_with(&mut ctx, root, || {});
        Switch::new(true)
            .label("Live")
            .mount_with(&mut ctx, root, || {});
        let mh = ConfirmDialog::new("Confirm")
            .confirm_label("Delete", ButtonTone::Danger)
            .mount_with(&mut ctx, move || c1.set(c1.get() + 1), || {}, None);
        (tnodes[0], snodes[0], st, mh.panel())
    };
    app.step_window(win, 16.0).unwrap();
    let sel_w = app
        .window(win)
        .unwrap()
        .node_rect(sel_trig)
        .unwrap()
        .size
        .width
        .0;
    assert!(sel_w <= 122.0);
    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 1);
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    assert_eq!(confirmed.get(), 0);
    assert_eq!(app.window(win).unwrap().focus_trap_depth(), 0);
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(tab_first, true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    assert!(picked.get() > 0);
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(seg_first, true);
    }
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    assert!(picked.get() >= 10);
}

#[test]
fn theme_contrast_floors_and_monochrome_icon_white_matte_proof() {
    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let theme = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            reduce_motion: false,
        });
        let p = theme.palette;
        assert!(wcag_contrast_ratio(p.text_primary, p.canvas) >= 7.0);
        assert!(wcag_contrast_ratio(p.text_primary, p.input_well) >= 7.0);
        assert!(wcag_contrast_ratio(p.text_secondary, p.canvas) >= 4.0);
        assert!(wcag_contrast_ratio(p.on_accent, p.accent) >= 4.5);
    }
    for &name in IconName::ALL {
        let img = Icon::new(name).size(px(16.0)).rasterize(ScaleFactor::ONE);
        for px_rgba in img.pixels.as_chunks::<4>().0 {
            let a = px_rgba[3];
            if a > 0 {
                let exp = ui::color::linear_to_srgb_u8(a as f32 / 255.0);
                assert_eq!(px_rgba[0], exp);
                assert_eq!(px_rgba[1], exp);
                assert_eq!(px_rgba[2], exp);
            } else {
                assert_eq!(*px_rgba, [0, 0, 0, 0]);
            }
        }
    }

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
                Just(1e-320f64),
                Just(5e-321f64),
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
    fn prop_treemap_top_k_prefix_maximal_and_never_overflows(
        entries in prop::collection::vec(
            (
                prop_oneof![
                    0.01f64..1_000_000.0f64,
                    1.0f64..100.0f64,
                    Just(1e-320f64),
                    Just(5e-321f64),
                    Just(0.0f64),
                    Just(-1.0f64),
                    Just(f64::NAN),
                ],
                "[A-Z0-9]{1,12}",
            ),
            0..40,
        ),
        bw in 20.0f32..=1200.0f32,
        bh in 20.0f32..=1200.0f32,
    ) {
        thread_local! {
            static SHAPER: RefCell<TextShaper> = RefCell::new(TextShaper::new());
        }
        let items: Vec<TreemapItem> = entries
            .into_iter()
            .enumerate()
            .map(|(i, (weight, title))| TreemapItem {
                id: format!("p-{i}").into(),
                title: title.into(),
                subtitle: "+1.25%".into(),
                weight,
                tone: TreemapTone::Up,
            })
            .collect();
        let positive_prefix_count = items
            .iter()
            .take_while(|i| i.weight.is_finite() && i.weight > 0.0)
            .count();
        let max_possible = positive_prefix_count.min(30);
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(bw), px(bh));
        let mut scratch = Vec::new();
        let mut out = Vec::new();
        fit_treemap_top_k(&items, bounds, TREEMAP_GUTTER, 30, &mut scratch, &mut out);

        let k = out.len();
        prop_assert!(k <= max_possible);
        let mut indices: Vec<usize> = out.iter().map(|ft| ft.index).collect();
        indices.sort_unstable();
        prop_assert_eq!(indices, (0..k).collect::<Vec<_>>());

        let title_style = |fs: f32| {
            let mut st = TextStyle::default()
                .with_family_role(FontFamilyRole::Sans)
                .with_size(px(fs))
                .with_weight(700)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Clip)
                .with_max_lines(Some(1));
            st.line_height = 1.15;
            st
        };

        SHAPER.with(|cell| -> Result<(), TestCaseError> {
            let mut shaper = cell.borrow_mut();
            for ft in &out {
                prop_assert!(ft.title_font_size >= MIN_TITLE_FS);
                let inner_w = ft.rect.size.width.0 - 2.0 * TILE_PAD_X;
                let inner_h = ft.rect.size.height.0 - 2.0 * TILE_PAD_Y;
                let shaped = shaper.shape(
                    &items[ft.index].title,
                    &[],
                    &title_style(ft.title_font_size),
                    None,
                );
                prop_assert!(
                    shaped.width <= inner_w && shaped.height <= inner_h,
                    "tile {} (`{}`) {}x{} overflowed inner {}x{}",
                    ft.index,
                    items[ft.index].title,
                    shaped.width,
                    shaped.height,
                    inner_w,
                    inner_h
                );
            }
            if k < max_possible {
                let next_weights: Vec<f64> = items[..=k].iter().map(|i| i.weight).collect();
                compute_treemap_layout_into(&next_weights, bounds, TREEMAP_GUTTER, &mut scratch);
                prop_assert_eq!(scratch.len(), k + 1);
                let min_st = title_style(MIN_TITLE_FS);
                let any_cannot_fit = scratch.iter().any(|lr| {
                    let avail_w = lr.rect.size.width.0 - 2.0 * (TILE_PAD_X + 1.5);
                    let avail_h = lr.rect.size.height.0 - 2.0 * (TILE_PAD_Y + 1.5);
                    if avail_w <= 0.0 || avail_h <= 0.0 {
                        return true;
                    }
                    let shaped = shaper.shape(&items[lr.index].title, &[], &min_st, None);
                    avail_w < shaped.width + 0.5 + 1e-3 || avail_h < shaped.height + 0.5 + 1e-3
                });
                prop_assert!(
                    any_cannot_fit,
                    "prefix 0..={k} unexpectedly fit all tiles at MIN_TITLE_FS in {bw}x{bh}"
                );
            }
            Ok(())
        })?;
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

#[derive(Clone, Debug)]
enum MultiOp {
    SetSelected(Vec<usize>),
    Toggle(usize),
    SelectAll,
    Clear,
    SetOptions(usize, Vec<usize>),
}

fn multi_op_strategy() -> impl Strategy<Value = MultiOp> {
    prop_oneof![
        prop::collection::vec(0usize..48usize, 0..16).prop_map(MultiOp::SetSelected),
        (0usize..48usize).prop_map(MultiOp::Toggle),
        Just(MultiOp::SelectAll),
        Just(MultiOp::Clear),
        (
            0usize..32usize,
            prop::collection::vec(0usize..40usize, 0..12)
        )
            .prop_map(|(n, s)| MultiOp::SetOptions(n, s)),
    ]
}

fn make_prop_options(n: usize) -> Vec<SelectOption> {
    (0..n)
        .map(|i| {
            let opt = SelectOption::new(format!("id-{i}"), format!("Label-{i}"));
            if i % 3 == 0 {
                opt.trigger_label(format!("T{i}"))
            } else {
                opt
            }
        })
        .collect()
}

fn trigger_label_text(opt: &SelectOption) -> &str {
    opt.trigger_label.as_deref().unwrap_or(opt.label.as_str())
}

#[test]
fn prop_multi_select_state_machine_and_trigger_invariants() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "multi-prop-sm",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let app_cell = RefCell::new(app);

    proptest!(ProptestConfig::with_cases(64), |(
        init_count in 0usize..32usize,
        init_sel in prop::collection::vec(0usize..40usize, 0..16),
        ops in prop::collection::vec(multi_op_strategy(), 1..24),
        use_combo in any::<bool>(),
    )| {
        let mut app_ref = app_cell.borrow_mut();
        let mut opts = make_prop_options(init_count);
        let mut expected: BTreeSet<usize> = init_sel.iter().copied().filter(|&i| i < init_count).collect();
        let (mut ms, mut mc) = {
            let w = app_ref.window_mut(win).expect("win");
            let root = w.root();
            w.clear_children(root);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let container = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            if use_combo {
                let h = MultiCombobox::new(opts.clone(), init_sel)
                    .placeholder("None")
                    .animate_enter(false)
                    .mount(&mut ctx, container);
                (None, Some(h))
            } else {
                let h = MultiSelect::new(opts.clone(), init_sel)
                    .placeholder("None")
                    .animate_enter(false)
                    .mount(&mut ctx, container);
                (Some(h), None)
            }
        };

        let check_invariants = |w: &ui::app::Window,
                                trig: ui::tree::NodeId,
                                actual: Vec<usize>,
                                opts: &[SelectOption],
                                expected: &BTreeSet<usize>|
         -> Result<(), TestCaseError> {
            let exp_vec: Vec<usize> = expected.iter().copied().collect();
            prop_assert_eq!(&actual, &exp_vec);
            for pair in actual.windows(2) {
                prop_assert!(pair[0] < pair[1]);
            }
            prop_assert!(actual.iter().all(|&i| i < opts.len()));

            let ch = w.children(trig);
            let label_node = ch[0];
            let badge_node = ch[1];
            let badge_text = w.first_child(badge_node).expect("badge text");

            match actual.as_slice() {
                [] => {
                    prop_assert_eq!(w.text(label_node), Some("None"));
                    prop_assert_eq!(w.a11y_label(trig), Some("None"));
                    prop_assert_eq!(w.a11y_value(trig), None);
                    prop_assert!(w.layout_style(badge_node).expect("badge").is_display_none());
                }
                [only] => {
                    let t = trigger_label_text(&opts[*only]);
                    prop_assert_eq!(w.text(label_node), Some(t));
                    prop_assert_eq!(w.a11y_label(trig), Some(t));
                    prop_assert_eq!(w.a11y_value(trig), Some(t));
                    prop_assert!(w.layout_style(badge_node).expect("badge").is_display_none());
                }
                [first, rest @ ..] => {
                    let t0 = trigger_label_text(&opts[*first]);
                    let badge_str = format!("+{}", rest.len());
                    let expected_a11y_lbl = format!("{t0} {badge_str}");
                    let expected_a11y_val = actual
                        .iter()
                        .map(|&i| trigger_label_text(&opts[i]))
                        .collect::<Vec<_>>()
                        .join(", ");
                    prop_assert_eq!(w.text(label_node), Some(t0));
                    prop_assert_eq!(w.a11y_label(trig), Some(expected_a11y_lbl.as_str()));
                    prop_assert_eq!(w.a11y_value(trig), Some(expected_a11y_val.as_str()));
                    prop_assert!(!w.layout_style(badge_node).expect("badge").is_display_none());
                    prop_assert_eq!(w.text(badge_text), Some(badge_str.as_str()));
                }
            }
            Ok(())
        };

        {
            let w = app_ref.window(win).expect("win");
            let (trig, sel) = match (&ms, &mc) {
                (Some(h), None) => (h.root(), h.selected()),
                (None, Some(h)) => (h.root(), h.selected()),
                _ => unreachable!(),
            };
            check_invariants(w, trig, sel, &opts, &expected)?;
        }

        for op in ops {
            let w = app_ref.window_mut(win).expect("win");
            match op {
                MultiOp::SetSelected(next) => {
                    let normalized: BTreeSet<usize> =
                        next.iter().copied().filter(|&i| i < opts.len()).collect();
                    let changed_exp = normalized != expected;
                    expected = normalized;
                    let changed_act = match (&mut ms, &mut mc) {
                        (Some(h), None) => h.set_selected(w, next, &theme),
                        (None, Some(h)) => h.set_selected(w, next, &theme),
                        _ => unreachable!(),
                    };
                    prop_assert_eq!(changed_act, changed_exp);
                }
                MultiOp::Toggle(idx) => {
                    let changed_exp = if idx < opts.len() {
                        if !expected.remove(&idx) {
                            expected.insert(idx);
                        }
                        true
                    } else {
                        false
                    };
                    let changed_act = match (&mut ms, &mut mc) {
                        (Some(h), None) => h.toggle(w, idx, &theme),
                        (None, Some(h)) => h.toggle(w, idx, &theme),
                        _ => unreachable!(),
                    };
                    prop_assert_eq!(changed_act, changed_exp);
                }
                MultiOp::SelectAll => {
                    let full: BTreeSet<usize> = (0..opts.len()).collect();
                    let changed_exp = full != expected;
                    expected = full;
                    let changed_act = match (&mut ms, &mut mc) {
                        (Some(h), None) => h.select_all(w, &theme),
                        (None, Some(h)) => h.select_all(w, &theme),
                        _ => unreachable!(),
                    };
                    prop_assert_eq!(changed_act, changed_exp);
                }
                MultiOp::Clear => {
                    let changed_exp = !expected.is_empty();
                    expected.clear();
                    let changed_act = match (&mut ms, &mut mc) {
                        (Some(h), None) => h.clear(w, &theme),
                        (None, Some(h)) => h.clear(w, &theme),
                        _ => unreachable!(),
                    };
                    prop_assert_eq!(changed_act, changed_exp);
                }
                MultiOp::SetOptions(new_n, next) => {
                    opts = make_prop_options(new_n);
                    expected = next.iter().copied().filter(|&i| i < new_n).collect();
                    match (&mut ms, &mut mc) {
                        (Some(h), None) => h.set_options(w, opts.clone(), next, &theme),
                        (None, Some(h)) => h.set_options(w, opts.clone(), next, &theme),
                        _ => unreachable!(),
                    }
                }
            }
            let (trig, sel) = match (&ms, &mc) {
                (Some(h), None) => (h.root(), h.selected()),
                (None, Some(h)) => (h.root(), h.selected()),
                _ => unreachable!(),
            };
            check_invariants(w, trig, sel, &opts, &expected)?;
        }
    });
}

#[test]
fn prop_multi_combobox_zero_alloc_filter_matches_reference() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "multi-prop-filter",
            LogicalSize::new(px(480.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let app_cell = RefCell::new(app);

    let opt_strategy = (
        "[A-Za-z0-9 _./-]{1,24}",
        prop::option::of("[A-Za-z0-9 _./-]{1,24}"),
    );

    proptest!(ProptestConfig::with_cases(64), |(
        specs in prop::collection::vec(opt_strategy, 1..14),
        query in "[A-Za-z0-9 _./-]{0,80}",
    )| {
        let mut app_ref = app_cell.borrow_mut();
        let options: Vec<SelectOption> = specs
            .iter()
            .enumerate()
            .map(|(i, (lbl, meta))| {
                let mut o = SelectOption::new(format!("id-{i}"), lbl.clone());
                if let Some(m) = meta {
                    o = o.meta(m.clone());
                }
                o
            })
            .collect();

        let (mut mc_handle, search_node) = {
            let w = app_ref.window_mut(win).expect("win");
            let root = w.root();
            w.clear_children(root);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let container = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let mut mc = MultiCombobox::new(options.clone(), vec![])
                .max_popup_height(px(640.0))
                .animate_enter(false)
                .mount(&mut ctx, container);
            prop_assert!(mc.open(ctx.window, false));
            let panel = ctx.window.top_popup_root().expect("mc panel");
            let mut stack = vec![panel];
            let mut sn = None;
            while let Some(n) = stack.pop() {
                if ctx.window.editor(n).is_some() {
                    sn = Some(n);
                    break;
                }
                for c in ctx.window.children(n) {
                    stack.push(c);
                }
            }
            (mc, sn.expect("search node"))
        };

        app_ref.step_window(win, 16.0).expect("open layout");
        {
            let w = app_ref.window_mut(win).expect("win");
            w.set_editor_text_undoable(search_node, &query, true);
        }
        app_ref.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
        app_ref.step_window(win, 16.0).expect("filter step");

        let needle = query.trim().to_ascii_lowercase();
        let expected_labels: Vec<String> = options
            .iter()
            .filter(|o| {
                needle.is_empty()
                    || o.label.to_ascii_lowercase().contains(&needle)
                    || o.meta
                        .as_ref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains(&needle))
            })
            .map(|o| o.label.to_string())
            .collect();

        {
            let w = app_ref.window(win).expect("win");
            let panel = w.top_popup_root().expect("mc panel");
            let scroll_outer = *w.children(panel).last().expect("scroll outer");
            let vp = w.first_child(scroll_outer).expect("vp");
            let items_col = w.first_child(vp).expect("items_col");
            let actual_labels: Vec<String> = w
                .children(items_col)
                .into_iter()
                .filter(|&row| w.layout_style(row).is_some_and(|s| !s.is_display_none()))
                .filter_map(|row| w.a11y_label(row).map(str::to_owned))
                .collect();
            prop_assert_eq!(actual_labels, expected_labels);
        }

        let w = app_ref.window_mut(win).expect("win");
        let _ = mc_handle.close(w);
    });
}
