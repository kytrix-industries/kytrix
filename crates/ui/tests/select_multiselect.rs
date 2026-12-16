use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use accesskit::{NodeId as A11yNodeId, Role, TreeId, TreeUpdate};
use accesskit_consumer::{NodeRef, Tree as A11yTree, TreeChangeHandler};
use smol_str::SmolStr;
use ui::{
    color::Color,
    controls::{
        button::Button,
        overlay::{ModalPreset, ModalShell},
        scrollbar::{REST_OPACITY, THUMB_REST_THICKNESS_PX},
        select::{Combobox, MultiCombobox, MultiSelect, Select, SelectOption, SelectTone},
    },
    event::{InputKind, KeyCode, KeyState, Modifiers, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow},
    theme::{ControlSize, MarketColorScheme, Theme, ThemeConfig, blend_over},
    tree::{FocusPolicy, NodeId, WindowId},
};

struct NoopA11yHandler;

impl TreeChangeHandler for NoopA11yHandler {
    fn node_added(&mut self, _node: &NodeRef) {}
    fn node_updated(&mut self, _old_node: &NodeRef, _new_node: &NodeRef) {}
    fn focus_moved(&mut self, _old_node: Option<&NodeRef>, _new_node: Option<&NodeRef>) {}
    fn node_removed(&mut self, _node: &NodeRef) {}
}

fn a11y_id(node: NodeId) -> A11yNodeId {
    A11yNodeId(node.to_bits().wrapping_add(1))
}

fn make_app(w: f32, h: f32, scale: f32) -> (HeadlessApp, WindowId, Arc<Theme>) {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "select-multiselect-test",
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::new(scale),
        )
        .expect("create window");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    app.window_mut(win).expect("win").set_reduce_motion(true);
    (app, win, theme)
}

fn center_pt(app: &HeadlessApp, win: WindowId, node: NodeId) -> (f32, f32) {
    let r = app.window(win).expect("win").node_screen_rect(node);
    (
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    )
}

fn rect_of(app: &HeadlessApp, win: WindowId, node: NodeId) -> LogicalRect {
    app.window(win).expect("win").node_screen_rect(node)
}

fn find_scroll_area_parts(w: &ui::app::Window, panel: NodeId) -> (NodeId, NodeId, NodeId) {
    let outer = *w.children(panel).last().expect("scroll outer");
    let kids = w.children(outer);
    (outer, kids[0], kids[1])
}

fn find_search_nodes(w: &ui::app::Window, panel: NodeId) -> (NodeId, NodeId) {
    let mut stack = vec![panel];
    let mut text_node = None;
    let mut clear_btn = None;
    while let Some(n) = stack.pop() {
        if w.editor(n).is_some() {
            text_node = Some(n);
        }
        if w.a11y_role(n) == Some(Role::Button) && w.a11y_label(n) == Some("Clear search") {
            clear_btn = Some(n);
        }
        for c in w.children(n) {
            stack.push(c);
        }
    }
    (
        text_node.expect("search text node"),
        clear_btn.expect("search clear button"),
    )
}

fn trigger_parts(
    w: &ui::app::Window,
    trigger: NodeId,
    has_leading_icon: bool,
    clearable: bool,
) -> (Option<NodeId>, NodeId, NodeId, Option<NodeId>, NodeId) {
    let ch = w.children(trigger);
    let mut idx = 0usize;
    let leading = if has_leading_icon {
        let n = ch[idx];
        idx += 1;
        Some(n)
    } else {
        None
    };
    let label = ch[idx];
    let badge = ch[idx + 1];
    idx += 2;
    let clear_btn = if clearable {
        let n = ch[idx];
        idx += 1;
        Some(n)
    } else {
        None
    };
    let chevron = ch[idx];
    assert_eq!(idx + 1, ch.len());
    (leading, label, badge, clear_btn, chevron)
}

fn visible_rows(w: &ui::app::Window, items_col: NodeId) -> Vec<NodeId> {
    w.children(items_col)
        .into_iter()
        .filter(|&row| w.layout_style(row).is_some_and(|s| !s.is_display_none()))
        .collect()
}

fn row_check_icon(w: &ui::app::Window, row: NodeId) -> NodeId {
    let check_slot = w.first_child(row).expect("check slot");
    w.first_child(check_slot).expect("check icon")
}

fn row_label_node(w: &ui::app::Window, row: NodeId) -> NodeId {
    for c in w.children(row) {
        if w.text(c).is_some() {
            return c;
        }
    }
    panic!("row label node missing")
}

fn sample_options() -> Vec<SelectOption> {
    vec![
        SelectOption::new("btc", "Bitcoin Perpetual")
            .trigger_label("BTC-PERP")
            .meta("Binance")
            .icon(IconName::Activity),
        SelectOption::new("eth", "Ethereum Spot")
            .trigger_label("ETH-SPOT")
            .meta("OKX"),
        SelectOption::new("sol", "Solana Futures").icon(IconName::Globe),
        SelectOption::new("arb", "Arbitrum One"),
        SelectOption::new("sui", "Sui Network").meta("Perp"),
    ]
}

fn bulk_options(n: usize) -> Vec<SelectOption> {
    (0..n)
        .map(|i| {
            let opt = SelectOption::new(format!("id-{i}"), format!("Venue #{i:04} Spot/Perp"))
                .trigger_label(format!("V-{i:04}"));
            if i % 2 == 0 {
                opt.meta(format!("Tier-{}", i % 7))
            } else {
                opt
            }
        })
        .collect()
}

fn apply_a11y_update(tree: &mut A11yTree, upd: Option<TreeUpdate>) {
    if let Some(u) = upd {
        tree.update_and_process_changes(u, &mut NoopA11yHandler);
    }
}

fn key_tap_raw(app: &mut HeadlessApp, win: WindowId, code: KeyCode, repeat: bool) {
    app.inject_input(
        win,
        InputKind::Key {
            code,
            state: KeyState::Down,
            repeat,
            text: None,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::Key {
            code,
            state: KeyState::Up,
            repeat: false,
            text: None,
            modifiers: Modifiers::empty(),
        },
    );
}

#[test]
fn trigger_contract_sizes_badge_narrow_ellipsis_and_paint_only_fast_paths() {
    let (mut app, win, theme) = make_app(720.0, 520.0, 1.0);
    let p = theme.palette;
    let base_r = CornerRadii::all(theme.radius.base);

    let (mut h_xs, mut h_sm, h_md, mut h_narrow, mut h_fit, h_ghost, h_combo) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let opts_12: Vec<SelectOption> = (0..12)
            .map(|i| {
                SelectOption::new(format!("o{i}"), format!("Option {i}"))
                    .trigger_label(format!("Opt-{i}"))
            })
            .collect();
        let xs = MultiSelect::new(opts_12.clone(), vec![])
            .size(ControlSize::Xs)
            .placeholder("Choose venues")
            .clearable(true)
            .leading_icon(IconName::Layers)
            .tooltip("Venues XS")
            .animate_enter(false)
            .mount(&mut ctx, root);
        let sm = MultiSelect::new(opts_12.clone(), vec![0])
            .size(ControlSize::Sm)
            .width(px(180.0))
            .clearable(true)
            .animate_enter(false)
            .mount(&mut ctx, root);
        let md = MultiSelect::new(opts_12.clone(), vec![0, 1])
            .size(ControlSize::Md)
            .width(px(200.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let narrow = MultiSelect::new(
            vec![
                SelectOption::new("l0", "UltraLongFirstVenueIdentifierForTruncationCheck"),
                SelectOption::new("l1", "Second"),
                SelectOption::new("l2", "Third"),
                SelectOption::new("l3", "Fourth"),
            ],
            vec![0, 1, 2],
        )
        .size(ControlSize::Sm)
        .width(px(104.0))
        .clearable(true)
        .animate_enter(false)
        .mount(&mut ctx, root);
        let fit_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().align_center(),
            VisualStyle::default(),
        );
        let fit = MultiSelect::new(opts_12.clone(), vec![0])
            .size(ControlSize::Sm)
            .fit_content(true)
            .animate_enter(false)
            .mount(&mut ctx, fit_row);
        let ghost = MultiSelect::new(opts_12.clone(), vec![0, 1])
            .tone(SelectTone::Ghost)
            .popup_side(PopupSide::Top)
            .popup_align(PopupAlign::End)
            .popup_min_width(px(220.0))
            .max_popup_height(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let combo = MultiCombobox::new(opts_12, vec![1, 3])
            .size(ControlSize::Md)
            .placeholder("Filter...")
            .search_placeholder("Type here...")
            .empty_label("Nothing")
            .width(px(220.0))
            .fit_content(false)
            .popup_min_width(px(260.0))
            .max_popup_height(px(240.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::Start)
            .leading_icon(IconName::Search)
            .clearable(true)
            .tooltip("Multi combo")
            .animate_enter(false)
            .mount(&mut ctx, root);
        (xs, sm, md, narrow, fit, ghost, combo)
    };

    app.step_window(win, 16.0).expect("initial layout");

    {
        let w = app.window(win).expect("win");
        assert!((w.node_screen_rect(h_xs.root()).size.height.0 - 24.0).abs() <= 0.5);
        assert!((w.node_screen_rect(h_sm.root()).size.height.0 - 28.0).abs() <= 0.5);
        assert!((w.node_screen_rect(h_md.root()).size.height.0 - 32.0).abs() <= 0.5);
        assert!((w.node_screen_rect(h_combo.root()).size.height.0 - 32.0).abs() <= 0.5);
        assert_eq!(w.tooltip(h_xs.root()), Some("Venues XS"));
        assert_eq!(w.tooltip(h_combo.root()), Some("Multi combo"));

        let (_, xs_lbl, xs_badge, xs_clr, _) = trigger_parts(w, h_xs.root(), true, true);
        assert_eq!(w.text(xs_lbl), Some("Choose venues"));
        assert_eq!(
            w.text_content(xs_lbl)
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color),
            Some(p.text_muted)
        );
        assert!(w.layout_style(xs_badge).expect("badge").is_display_none());
        assert!(
            w.layout_style(xs_clr.expect("clr"))
                .expect("clr")
                .is_display_none()
        );

        let (_, sm_lbl, sm_badge, sm_clr, _) = trigger_parts(w, h_sm.root(), false, true);
        assert_eq!(w.text(sm_lbl), Some("Opt-0"));
        assert_eq!(
            w.text_content(sm_lbl)
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color),
            Some(p.text_primary)
        );
        assert!(w.layout_style(sm_badge).expect("badge").is_display_none());
        assert!(
            !w.layout_style(sm_clr.expect("clr"))
                .expect("clr")
                .is_display_none()
        );

        let (_, md_lbl, md_badge, _, _) = trigger_parts(w, h_md.root(), false, false);
        assert_eq!(w.text(md_lbl), Some("Opt-0"));
        let md_badge_vis = w.visual_style(md_badge).expect("badge vis");
        assert_eq!(md_badge_vis.background, p.hover_veil);
        assert_eq!(md_badge_vis.border.width, px(1.0));
        assert_eq!(md_badge_vis.border.color, p.divider);
        assert_eq!(md_badge_vis.corner_radius, base_r);
        let md_badge_txt = w.first_child(md_badge).expect("badge text");
        assert_eq!(w.text(md_badge_txt), Some("+1"));
        let bts = w
            .text_content(md_badge_txt)
            .and_then(|c| c.style_override.as_ref())
            .expect("badge text style");
        assert_eq!(bts.color, p.text_secondary);
        assert!(bts.tabular_nums);
        assert!((w.node_screen_rect(md_badge).size.height.0 - 16.0).abs() <= 0.5);

        let (_, nar_lbl, nar_badge, nar_clr, nar_chev) =
            trigger_parts(w, h_narrow.root(), false, true);
        let nar_r = w.node_screen_rect(h_narrow.root());
        let lbl_r = w.node_screen_rect(nar_lbl);
        let bdg_r = w.node_screen_rect(nar_badge);
        let clr_r = w.node_screen_rect(nar_clr.expect("clr"));
        let chv_r = w.node_screen_rect(nar_chev);
        assert!(bdg_r.size.width.0 > 12.0);
        assert!(lbl_r.right().0 <= bdg_r.origin.x.0 + 0.5);
        assert!(bdg_r.right().0 <= clr_r.origin.x.0 + 0.5);
        assert!(clr_r.right().0 <= chv_r.origin.x.0 + 0.5);
        assert!(chv_r.right().0 <= nar_r.right().0 + 0.5);
        assert_eq!(
            w.text_content(nar_lbl)
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.overflow),
            Some(TextOverflow::Ellipsis)
        );

        let ghost_vis = w.visual_style(h_ghost.root()).expect("ghost vis");
        assert_eq!(ghost_vis.background, Color::TRANSPARENT);
    }

    let fit_w_1 = rect_of(&app, win, h_fit.root()).size.width.0;
    {
        let w = app.window_mut(win).expect("win");
        assert!(h_fit.set_selected(w, vec![0, 1, 2], &theme));
    }
    app.step_window(win, 16.0).expect("fit resized");
    let fit_w_3 = rect_of(&app, win, h_fit.root()).size.width.0;
    assert!(fit_w_3 > fit_w_1);
    {
        let w = app.window_mut(win).expect("win");
        assert!(h_fit.set_selected(w, vec![1, 2], &theme));
    }
    app.step_window(win, 16.0).expect("fit first opt changed");
    {
        let w = app.window(win).expect("win");
        let (_, fit_lbl, _, _, _) = trigger_parts(w, h_fit.root(), false, false);
        assert_eq!(w.text(fit_lbl), Some("Opt-1"));
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_xs.set_selected(w, vec![0, 1], &theme));
    }
    app.step_window(win, 16.0).expect("xs badge");
    {
        let w = app.window(win).expect("win");
        let (_, _, xs_badge, _, _) = trigger_parts(w, h_xs.root(), true, true);
        assert!((w.node_screen_rect(xs_badge).size.height.0 - 16.0).abs() <= 0.5);
        assert!((w.node_screen_rect(h_xs.root()).size.height.0 - 24.0).abs() <= 0.5);
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_sm.set_selected(w, vec![0, 1], &theme));
    }
    app.step_window(win, 16.0).expect("sm 2 items");

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_sm.set_selected(w, vec![0, 1, 2], &theme));
    }
    let out_same_digit = app.step_window(win, 16.0).expect("sm 3 items paint only");
    assert!(!out_same_digit.did_layout);
    assert!(out_same_digit.did_paint);
    {
        let w = app.window(win).expect("win");
        let (_, _, sm_badge, _, _) = trigger_parts(w, h_sm.root(), false, true);
        let sm_badge_txt = w.first_child(sm_badge).expect("badge txt");
        assert_eq!(w.text(sm_badge_txt), Some("+2"));
        assert!((w.node_screen_rect(h_sm.root()).size.height.0 - 28.0).abs() <= 0.5);
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_sm.set_selected(w, vec![2, 3, 4], &theme));
    }
    let out_first_change = app
        .step_window(win, 16.0)
        .expect("sm first opt change paint only");
    assert!(!out_first_change.did_layout);
    {
        let w = app.window(win).expect("win");
        let (_, sm_lbl, _, _, _) = trigger_parts(w, h_sm.root(), false, true);
        assert_eq!(w.text(sm_lbl), Some("Opt-2"));
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_sm.select_all(w, &theme));
    }
    app.step_window(win, 16.0).expect("sm select all 12 items");
    {
        let w = app.window(win).expect("win");
        let (_, _, sm_badge, _, _) = trigger_parts(w, h_sm.root(), false, true);
        let sm_badge_txt = w.first_child(sm_badge).expect("badge txt");
        assert_eq!(w.text(sm_badge_txt), Some("+11"));
        assert!((w.node_screen_rect(h_sm.root()).size.height.0 - 28.0).abs() <= 0.5);
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_narrow.set_selected(w, vec![], &theme));
    }
    app.step_window(win, 16.0).expect("narrow cleared");
    assert!((rect_of(&app, win, h_narrow.root()).size.height.0 - 28.0).abs() <= 0.5);

    {
        let mut hg = h_ghost;
        let w = app.window_mut(win).expect("win");
        assert!(hg.open(w, false));
        app.step_window(win, 16.0).expect("ghost top open");
        let w = app.window(win).expect("win");
        let trig_r = w.node_screen_rect(hg.root());
        let panel = w.top_popup_root().expect("ghost panel");
        let panel_r = w.node_screen_rect(panel);
        assert!(panel_r.size.width.0 >= 220.0 - 0.5);
        assert!(panel_r.bottom().0 <= trig_r.origin.y.0 + 1.0);
    }
}

#[test]
fn popup_visuals_toggle_in_place_keyboard_a11y_and_handle_sync() {
    let (mut app, win, theme) = make_app(640.0, 480.0, 1.0);
    let p = theme.palette;
    let changes: Rc<RefCell<Vec<Vec<usize>>>> = Rc::new(RefCell::new(Vec::new()));
    let outside_clicks = Rc::new(Cell::new(0usize));

    let (mut handle, mut long_handle, outside_btn) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let ch = Rc::clone(&changes);
        let h = MultiSelect::new(sample_options(), vec![0, 2])
            .width(px(220.0))
            .max_popup_height(px(140.0))
            .animate_enter(false)
            .mount_with(&mut ctx, root, move |sel| {
                ch.borrow_mut().push(sel.to_vec());
            });
        let lh = MultiSelect::new(bulk_options(40), vec![0])
            .width(px(220.0))
            .max_popup_height(px(140.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let oc = Rc::clone(&outside_clicks);
        let btn = Button::new("Outside")
            .mount_with(&mut ctx, root, move || {
                oc.set(oc.get() + 1);
            })
            .root();
        (h, lh, btn)
    };
    app.step_window(win, 16.0).expect("init");

    app.activate_a11y(win);
    let mut a11y = A11yTree::new(app.take_a11y_update(win).expect("a11y"), true);
    {
        let st = a11y.state();
        let tn = st
            .node_by_tree_local_id(a11y_id(handle.root()), TreeId::ROOT)
            .expect("trigger a11y");
        assert_eq!(tn.data().role(), Role::ComboBox);
        assert_eq!(tn.data().is_expanded(), Some(false));
        assert_eq!(tn.data().label(), Some("BTC-PERP +1"));
        assert_eq!(tn.data().value(), Some("BTC-PERP, Solana Futures"));
    }

    let (tx, ty) = center_pt(&app, win, handle.root());
    app.click(win, tx, ty);
    app.step_window(win, 16.0).expect("open popup");
    assert!(handle.is_open());
    assert!(!handle.open(app.window_mut(win).expect("win"), false));
    apply_a11y_update(&mut a11y, app.take_a11y_update(win));
    let (panel, items_col) = {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("popup");
        let (_, vp, thumb) = find_scroll_area_parts(w, panel);
        let ic = w.first_child(vp).expect("items_col");
        let rows = visible_rows(w, ic);
        assert_eq!(rows.len(), 5);

        let r0_vis = w.visual_style(rows[0]).expect("r0 vis");
        assert_eq!(r0_vis.background, blend_over(p.hover_veil, p.accent_soft));
        assert_eq!(
            w.visual_style(row_check_icon(w, rows[0]))
                .expect("chk0")
                .opacity,
            1.0
        );
        assert_eq!(
            w.text_content(row_label_node(w, rows[0]))
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color),
            Some(p.accent)
        );
        let r0_icon = w.children(rows[0])[1];
        assert!(!w.layout_style(r0_icon).expect("r0 icon").is_display_none());
        assert_eq!(w.image_content(r0_icon).expect("img").tint, p.accent);
        let r0_meta = *w.children(rows[0]).last().expect("r0 meta");
        assert!(!w.layout_style(r0_meta).expect("r0 meta").is_display_none());
        let vp_r = w.node_screen_rect(vp);
        let r0_r = w.node_screen_rect(rows[0]);
        assert!((r0_r.right().0 - vp_r.right().0).abs() <= 0.5);
        let r0_meta_r = w.node_screen_rect(r0_meta);
        let thumb_r = w.node_motion(thumb).rect_override().expect("thumb rect");
        assert_eq!(thumb_r[2], THUMB_REST_THICKNESS_PX);
        assert_eq!(w.node_motion(thumb).opacity, Some(REST_OPACITY));
        assert!(r0_meta_r.right().0 <= thumb_r[0] - 2.5);

        let r1_vis = w.visual_style(rows[1]).expect("r1 vis");
        assert_eq!(r1_vis.background, Color::TRANSPARENT);
        assert_eq!(
            w.visual_style(row_check_icon(w, rows[1]))
                .expect("chk1")
                .opacity,
            0.0
        );
        assert_eq!(
            w.text_content(row_label_node(w, rows[1]))
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color),
            Some(p.text_primary)
        );
        assert!(
            w.layout_style(w.children(rows[1])[1])
                .expect("r1 icon")
                .is_display_none()
        );

        let r2_vis = w.visual_style(rows[2]).expect("r2 vis");
        assert_eq!(r2_vis.background, p.accent_soft);
        assert!(
            w.layout_style(*w.children(rows[2]).last().expect("r2 meta"))
                .expect("r2 meta")
                .is_display_none()
        );

        let st = a11y.state();
        let trig_a11y = st
            .node_by_tree_local_id(a11y_id(handle.root()), TreeId::ROOT)
            .expect("trig");
        assert_eq!(trig_a11y.data().is_expanded(), Some(true));
        let list_a11y = st
            .node_by_tree_local_id(a11y_id(panel), TreeId::ROOT)
            .expect("list");
        assert_eq!(list_a11y.data().role(), Role::ListBox);
        assert!(list_a11y.data().is_multiselectable());
        assert_eq!(
            st.node_by_tree_local_id(a11y_id(rows[0]), TreeId::ROOT)
                .expect("opt0")
                .data()
                .is_selected(),
            Some(true)
        );
        assert_eq!(
            st.node_by_tree_local_id(a11y_id(rows[1]), TreeId::ROOT)
                .expect("opt1")
                .data()
                .is_selected(),
            Some(false)
        );
        (panel, ic)
    };

    let row1 = app.window(win).expect("win").children(items_col)[1];
    let (r1x, r1y) = center_pt(&app, win, row1);
    app.click(win, r1x, r1y);
    app.step_window(win, 16.0).expect("click row 1");
    assert!(handle.is_open());
    assert_eq!(handle.selected(), vec![0, 1, 2]);
    assert_eq!(changes.borrow().last().cloned(), Some(vec![0, 1, 2]));
    apply_a11y_update(&mut a11y, app.take_a11y_update(win));
    {
        let w = app.window(win).expect("win");
        assert_eq!(
            w.visual_style(row_check_icon(w, row1))
                .expect("chk1")
                .opacity,
            1.0
        );
        let st = a11y.state();
        assert_eq!(
            st.node_by_tree_local_id(a11y_id(row1), TreeId::ROOT)
                .expect("opt1")
                .data()
                .is_selected(),
            Some(true)
        );
    }

    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.step_window(win, 16.0).expect("highlight row 3");
    {
        let w = app.window(win).expect("win");
        let rows = visible_rows(w, items_col);
        assert_eq!(
            w.visual_style(rows[3]).expect("r3 hi").background,
            p.hover_veil
        );
        assert_eq!(w.focused_node(), Some(rows[3]));
    }
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 16.0).expect("space toggle 3");
    assert_eq!(handle.selected(), vec![0, 1, 2, 3]);
    assert!(handle.is_open());

    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0).expect("home enter toggle 0");
    assert_eq!(handle.selected(), vec![1, 2, 3]);
    assert!(handle.is_open());

    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.step_window(win, 16.0).expect("arrow down");
    assert_eq!(app.focused_node(win), Some(row1));

    let cb_len_before = changes.borrow().len();
    {
        let mut h_clone = handle.clone();
        let w = app.window_mut(win).expect("win");
        assert!(!h_clone.set_selected(w, vec![3, 1, 2, 1], &theme));
        assert!(h_clone.set_selected(w, vec![4, 1], &theme));
        assert!(h_clone.toggle(w, 0, &theme));
        assert!(!h_clone.toggle(w, 99, &theme));
        assert!(h_clone.select_all(w, &theme));
        assert!(!h_clone.select_all(w, &theme));
        assert!(h_clone.clear(w, &theme));
        assert!(!h_clone.clear(w, &theme));
        assert!(h_clone.toggle(w, 2, &theme));
    }
    app.step_window(win, 16.0)
        .expect("programmatic sync while open");
    assert_eq!(changes.borrow().len(), cb_len_before);
    assert!(handle.is_open());
    assert_eq!(handle.selected(), vec![2]);
    {
        let w = app.window(win).expect("win");
        let rows = visible_rows(w, items_col);
        assert_eq!(
            w.image_content(w.children(rows[2])[1])
                .expect("r2 icon")
                .tint,
            p.accent
        );
        assert_eq!(
            w.image_content(w.children(rows[0])[1])
                .expect("r0 icon")
                .tint,
            p.text_secondary
        );
    }

    let (ox, oy) = center_pt(&app, win, outside_btn);
    app.click(win, ox, oy);
    app.step_window(win, 16.0).expect("outside click dismiss");
    assert!(!handle.is_open());
    assert_eq!(outside_clicks.get(), 0);
    apply_a11y_update(&mut a11y, app.take_a11y_update(win));
    assert_eq!(
        a11y.state()
            .node_by_tree_local_id(a11y_id(handle.root()), TreeId::ROOT)
            .expect("trig")
            .data()
            .is_expanded(),
        Some(false)
    );
    assert!(
        a11y.state()
            .node_by_tree_local_id(a11y_id(panel), TreeId::ROOT)
            .is_none()
    );

    app.click(win, tx, ty);
    app.step_window(win, 16.0).expect("reopen");
    assert!(handle.is_open());
    app.click(win, tx, ty);
    app.step_window(win, 16.0).expect("trigger click close");
    assert!(!handle.is_open());

    {
        let w = app.window_mut(win).expect("win");
        assert!(w.focus_node(handle.root(), true));
    }
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 16.0).expect("kbd open");
    assert!(handle.is_open());
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("esc close");
    assert!(!handle.is_open());
    assert_eq!(app.focused_node(win), Some(handle.root()));
    assert!(app.focus_visible(win));

    {
        let w = app.window_mut(win).expect("win");
        assert!(long_handle.open(w, true));
    }
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.step_window(win, 16.0).expect("long open");
    let long_panel = app
        .window(win)
        .expect("win")
        .top_popup_root()
        .expect("long panel");
    let (_, long_vp, _) = find_scroll_area_parts(app.window(win).expect("win"), long_panel);
    {
        let w = app.window_mut(win).expect("win");
        assert!(w.set_scroll_offset(long_vp, LogicalPoint::new(px(0.0), px(700.0))));
    }
    app.step_window(win, 16.0).expect("scrolled offscreen");
    assert_eq!(app.focused_node(win), Some(long_panel));
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 16.0).expect("space on fallback list");
    assert_eq!(long_handle.selected(), Vec::<usize>::new());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("arrow + enter after fallback");
    assert_eq!(long_handle.selected(), vec![1]);
    {
        let w = app.window_mut(win).expect("win");
        assert!(long_handle.close(w));
        assert!(!long_handle.close(w));
    }
}

#[test]
fn clearable_disabled_set_options_empty_reentrant_dead_node_and_engine_edges() {
    let (mut app, win, theme) = make_app(640.0, 480.0, 1.0);
    let changes: Rc<RefCell<Vec<Vec<usize>>>> = Rc::new(RefCell::new(Vec::new()));

    let (mut h_clr, mut h_dis, mut h_empty, h_reent, mut h_combo_reent, plain_text_node, box_node) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let c1 = Rc::clone(&changes);
        let clr = MultiSelect::new(sample_options(), vec![0, 1])
            .clearable(true)
            .animate_enter(false)
            .mount_with(&mut ctx, root, move |sel| {
                c1.borrow_mut().push(sel.to_vec());
            });
        let dis = MultiSelect::new(sample_options(), vec![0, 1])
            .disabled(true)
            .clearable(true)
            .animate_enter(false)
            .mount(&mut ctx, root);
        let emp = MultiSelect::new(vec![], vec![])
            .animate_enter(false)
            .mount(&mut ctx, root);

        let reent_slot: Rc<RefCell<Option<ui::controls::select::MultiSelectHandle>>> =
            Rc::new(RefCell::new(None));
        let rs_cb = Rc::clone(&reent_slot);
        let reent = MultiSelect::new(sample_options(), vec![0])
            .animate_enter(false)
            .mount_with(&mut ctx, root, move |sel| {
                if let Some(h) = rs_cb.borrow().as_ref() {
                    assert_eq!(h.selected(), sel);
                    let _ = h.is_open();
                    let _ = h.root();
                }
            });
        *reent_slot.borrow_mut() = Some(reent.clone());

        let combo_reent = MultiCombobox::new(sample_options(), vec![0])
            .animate_enter(false)
            .mount(&mut ctx, root);

        let pt = ctx.mount_text(
            root,
            "Init",
            ui::theme::TextRole::Body,
            theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ctx.window.set_text_content(pt, TextContent::plain("Plain"));
        let bx = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        );
        (clr, dis, emp, reent, combo_reent, pt, bx)
    };
    app.step_window(win, 16.0).expect("init");

    {
        let w = app.window_mut(win).expect("win");
        w.set_text_color(box_node, theme.palette.accent);
        w.set_text_color(plain_text_node, theme.palette.accent);
        w.set_text_color(plain_text_node, theme.palette.accent);
        let dead_box = w
            .create_box(w.root(), LayoutStyle::default(), VisualStyle::default())
            .expect("dead");
        w.remove_node(dead_box);
        w.set_a11y_multiselectable(dead_box, true);
        w.set_a11y_selected(dead_box, Some(true));
        w.set_a11y_value(dead_box, Some(SmolStr::new_static("x")));
        w.set_a11y_multiselectable(box_node, false);
        w.set_a11y_multiselectable(box_node, true);
        w.set_a11y_multiselectable(box_node, true);
        w.set_a11y_selected(box_node, Some(true));
        w.set_a11y_selected(box_node, Some(true));
        w.set_a11y_value(box_node, Some(SmolStr::new_static("v1")));
        w.set_a11y_value(box_node, Some(SmolStr::new_static("v1")));
    }

    let clr_btn = {
        let w = app.window(win).expect("win");
        let (_, _, _, cb, _) = trigger_parts(w, h_clr.root(), false, true);
        let btn = cb.expect("clear btn");
        assert_eq!(w.focus_policy(btn), FocusPolicy::None);
        assert_eq!(w.a11y_role(btn), Some(Role::Button));
        assert_eq!(w.a11y_label(btn), Some("Clear selection"));
        assert!(!w.layout_style(btn).expect("clr lay").is_display_none());

        let (_, _, _, dis_cb, _) = trigger_parts(w, h_dis.root(), false, true);
        assert!(
            w.layout_style(dis_cb.expect("dis clr"))
                .expect("dis clr")
                .is_display_none()
        );
        assert_eq!(w.focus_policy(h_dis.root()), FocusPolicy::None);
        assert_eq!(w.visual_style(h_dis.root()).expect("dis vis").opacity, 0.45);
        btn
    };

    let (cx, cy) = center_pt(&app, win, clr_btn);
    app.click(win, cx, cy);
    app.step_window(win, 16.0).expect("clear closed");
    assert!(!h_clr.is_open());
    assert_eq!(h_clr.selected(), Vec::<usize>::new());
    assert_eq!(changes.borrow().last().cloned(), Some(vec![]));
    {
        let w = app.window(win).expect("win");
        let (_, lbl, _, _, _) = trigger_parts(w, h_clr.root(), false, true);
        assert_eq!(w.text(lbl), Some("Select..."));
        assert!(
            w.layout_style(clr_btn)
                .expect("clr hidden")
                .is_display_none()
        );
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_clr.set_selected(w, vec![0, 2], &theme));
        assert!(h_clr.open(w, false));
    }
    app.step_window(win, 16.0).expect("open clearable");
    assert!(h_clr.is_open());
    let (cx_open, cy_open) = center_pt(&app, win, clr_btn);
    app.click(win, cx_open, cy_open);
    app.step_window(win, 16.0)
        .expect("click owner clear while open");
    assert!(!h_clr.is_open());
    assert_eq!(h_clr.selected(), vec![0, 2]);

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_clr.open(w, false));
        assert!(h_clr.set_disabled(w, true, &theme));
        assert!(!h_clr.set_disabled(w, true, &theme));
        assert!(!h_clr.is_open());
        assert!(!h_clr.open(w, false));
    }
    app.step_window(win, 16.0).expect("disabled closed popup");
    assert!(
        app.window(win)
            .expect("win")
            .layout_style(clr_btn)
            .expect("clr hidden when disabled")
            .is_display_none()
    );
    {
        let w = app.window_mut(win).expect("win");
        assert!(h_clr.set_disabled(w, false, &theme));
        assert!(h_dis.set_disabled(w, false, &theme));
    }
    app.step_window(win, 16.0).expect("re-enabled");
    assert!(
        !app.window(win)
            .expect("win")
            .layout_style(clr_btn)
            .expect("clr shown again")
            .is_display_none()
    );

    {
        let w = app.window_mut(win).expect("win");
        assert!(h_clr.open(w, false));
        assert!(h_clr.is_open());
        h_clr.set_options(
            w,
            vec![
                SelectOption::new("n0", "NewZero"),
                SelectOption::new("n1", "NewOne"),
            ],
            vec![0, 99],
            &theme,
        );
    }
    app.step_window(win, 16.0).expect("set_options");
    assert!(!h_clr.is_open());
    assert_eq!(h_clr.selected(), vec![0]);
    {
        let w = app.window(win).expect("win");
        let (_, lbl, _, _, _) = trigger_parts(w, h_clr.root(), false, true);
        assert_eq!(w.text(lbl), Some("NewZero"));
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(!h_empty.open(w, false));
        assert!(!h_empty.select_all(w, &theme));
        assert!(!h_empty.toggle(w, 0, &theme));
        assert!(!h_empty.set_selected(w, vec![0], &theme));
        assert!(!h_empty.clear(w, &theme));
    }
    let (ex, ey) = center_pt(&app, win, h_empty.root());
    app.click(win, ex, ey);
    assert!(!h_empty.is_open());

    let (rx, ry) = center_pt(&app, win, h_reent.root());
    app.click(win, rx, ry);
    app.step_window(win, 16.0).expect("open reentrant");
    let reent_panel = app
        .window(win)
        .expect("win")
        .top_popup_root()
        .expect("reent popup");
    let (_, reent_vp, _) = find_scroll_area_parts(app.window(win).expect("win"), reent_panel);
    let reent_row1 = {
        let w = app.window(win).expect("win");
        let ic = w.first_child(reent_vp).expect("ic");
        visible_rows(w, ic)[1]
    };
    let (r1x, r1y) = center_pt(&app, win, reent_row1);
    app.click(win, r1x, r1y);
    app.step_window(win, 16.0).expect("reentrant toggle");
    assert_eq!(h_reent.selected(), vec![0, 1]);

    let combo_close_slot: Rc<RefCell<Option<ui::controls::select::MultiComboboxHandle>>> =
        Rc::new(RefCell::new(None));
    let mut h_mc_close = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        let slot = Rc::clone(&combo_reent_slot(&combo_close_slot));
        let h = MultiCombobox::new(sample_options(), vec![0])
            .animate_enter(false)
            .mount_with(&mut ctx, root, move |sel| {
                if let Some(mh) = slot.borrow().as_ref() {
                    assert_eq!(mh.selected(), sel);
                    assert!(mh.is_open());
                }
            });
        *combo_close_slot.borrow_mut() = Some(h.clone());
        h
    };
    app.step_window(win, 16.0).expect("mc close");
    {
        let w = app.window_mut(win).expect("win");
        assert!(h_mc_close.open(w, false));
    }
    app.step_window(win, 16.0).expect("mc close open");
    let mc_row1 = {
        let w = app.window(win).expect("win");
        let p = w.top_popup_root().expect("mc close panel");
        let (_, mvp, _) = find_scroll_area_parts(w, p);
        let mic = w.first_child(mvp).expect("mic");
        visible_rows(w, mic)[1]
    };
    let (mcx1, mcy1) = center_pt(&app, win, mc_row1);
    app.click(win, mcx1, mcy1);
    app.step_window(win, 16.0).expect("mc reentrant click");
    assert_eq!(h_mc_close.selected(), vec![0, 1]);
    {
        let w = app.window_mut(win).expect("win");
        assert!(h_mc_close.close(w));
        assert!(!h_mc_close.close(w));
        assert!(h_mc_close.set_selected(w, vec![2], &theme));
        assert!(h_mc_close.select_all(w, &theme));
        assert!(h_mc_close.clear(w, &theme));
        assert!(h_mc_close.toggle(w, 0, &theme));
        assert!(h_mc_close.set_disabled(w, true, &theme));
        assert!(!h_mc_close.set_disabled(w, true, &theme));
        assert!(h_mc_close.set_disabled(w, false, &theme));
        h_mc_close.set_options(w, sample_options(), vec![0], &theme);
    }

    {
        let w = app.window_mut(win).expect("win");
        let dead_root = h_clr.root();
        w.remove_node(dead_root);
        assert!(!h_clr.set_selected(w, vec![1], &theme));
        assert!(!h_clr.toggle(w, 0, &theme));
        assert!(!h_clr.select_all(w, &theme));
        assert!(!h_clr.clear(w, &theme));
        assert!(!h_clr.set_disabled(w, true, &theme));
        assert!(!h_clr.open(w, false));
        h_clr.set_options(w, vec![], vec![], &theme);

        let mc_root = h_mc_close.root();
        w.remove_node(mc_root);
        assert!(!h_mc_close.set_selected(w, vec![0], &theme));
        assert!(!h_mc_close.toggle(w, 0, &theme));
        assert!(!h_mc_close.select_all(w, &theme));
        assert!(!h_mc_close.clear(w, &theme));
        assert!(!h_mc_close.set_disabled(w, true, &theme));
        assert!(!h_mc_close.open(w, false));
        h_mc_close.set_options(w, vec![], vec![], &theme);

        let cr2 = h_combo_reent.root();
        assert!(h_combo_reent.open(w, false));
        assert!(h_combo_reent.close(w));
        w.remove_node(cr2);
    }
}

fn combo_reent_slot(
    r: &Rc<RefCell<Option<ui::controls::select::MultiComboboxHandle>>>,
) -> Rc<RefCell<Option<ui::controls::select::MultiComboboxHandle>>> {
    Rc::clone(r)
}

#[test]
fn multi_combobox_search_keyboard_empty_clear_scrollbar_and_single_pool_parity() {
    let (mut app, win, theme) = make_app(720.0, 560.0, 1.0);
    let changes: Rc<RefCell<Vec<Vec<usize>>>> = Rc::new(RefCell::new(Vec::new()));

    let (mc, mut single_sel, mut single_combo) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let mut opts = sample_options();
        for i in 5..24 {
            opts.push(
                SelectOption::new(format!("extra-{i}"), format!("Venue Extra {i}"))
                    .meta(format!("M-{i}")),
            );
        }
        let ch = Rc::clone(&changes);
        let mc_h = MultiCombobox::new(opts.clone(), vec![2])
            .width(px(220.0))
            .max_popup_height(px(220.0))
            .animate_enter(false)
            .mount_with(&mut ctx, root, move |sel| {
                ch.borrow_mut().push(sel.to_vec());
            });
        let s_h = Select::new(bulk_options(100), Some(60))
            .max_popup_height(px(180.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let c_h = Combobox::new(bulk_options(100), Some(75))
            .max_popup_height(px(200.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        (mc_h, s_h, c_h)
    };
    app.step_window(win, 16.0).expect("init");

    let (mcx, mcy) = center_pt(&app, win, mc.root());
    app.click(win, mcx, mcy);
    app.step_window(win, 16.0).expect("open multi combobox");
    assert!(mc.is_open());

    let (search_text, search_clear, vp, thumb, items_col) = {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("mc panel");
        let (st, sc) = find_search_nodes(w, panel);
        assert_eq!(w.focused_node(), Some(st));
        let (_, vp, thumb) = find_scroll_area_parts(w, panel);
        let thumb_r = w.node_motion(thumb).rect_override().expect("thumb rect");
        assert_eq!(thumb_r[2], THUMB_REST_THICKNESS_PX);
        assert_eq!(w.node_motion(thumb).opacity, Some(REST_OPACITY));
        let ic = w.first_child(vp).expect("ic");
        let rows = visible_rows(w, ic);
        let vp_r = w.node_screen_rect(vp);
        let r0_r = w.node_screen_rect(rows[0]);
        assert!((r0_r.right().0 - vp_r.right().0).abs() <= 0.5);
        let first_meta = *w.children(rows[0]).last().expect("meta");
        assert!(w.node_screen_rect(first_meta).right().0 <= thumb_r[0] - 2.5);
        (st, sc, vp, thumb, ic)
    };

    app.type_text(win, "  okx");
    app.step_window(win, 16.0).expect("filter okx");
    {
        let w = app.window(win).expect("win");
        let rows = visible_rows(w, items_col);
        assert_eq!(rows.len(), 1);
        assert_eq!(w.a11y_label(rows[0]), Some("Ethereum Spot"));
        assert_eq!(w.node_motion(thumb).rect_override(), Some([0.0; 4]));
        assert_eq!(w.node_motion(thumb).opacity, Some(0.0));
    }

    let (scx, scy) = center_pt(&app, win, search_clear);
    app.click(win, scx, scy);
    app.step_window(win, 16.0).expect("clear search");
    assert_eq!(
        app.window(win)
            .expect("win")
            .editor_text(search_text)
            .as_deref(),
        Some("")
    );
    assert!(visible_rows(app.window(win).expect("win"), items_col).len() > 5);

    app.type_text(win, "Spot");
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Space,
            state: KeyState::Down,
            repeat: false,
            text: Some(SmolStr::new_static(" ")),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Space,
            state: KeyState::Up,
            repeat: false,
            text: None,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("space in search");
    assert_eq!(
        app.window(win)
            .expect("win")
            .editor_text(search_text)
            .as_deref(),
        Some("Spot ")
    );
    assert_eq!(mc.selected(), vec![2]);

    {
        let w = app.window_mut(win).expect("win");
        w.set_editor_text_undoable(search_text, " ", true);
    }
    app.type_text(win, "   ");
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    app.step_window(win, 16.0).expect("trim empty");

    {
        let w = app.window_mut(win).expect("win");
        w.set_editor_text_undoable(search_text, "venue", true);
    }
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    app.step_window(win, 16.0).expect("back to venu");

    let row0 = {
        let w = app.window(win).expect("win");
        let rows = visible_rows(w, items_col);
        assert!(rows.len() >= 2);
        rows[0]
    };

    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    key_tap_raw(&mut app, win, KeyCode::Enter, true);
    app.step_window(win, 16.0).expect("repeat enter ignored");
    assert_eq!(mc.selected(), vec![2]);
    key_tap_raw(&mut app, win, KeyCode::Enter, false);
    app.step_window(win, 16.0).expect("enter toggle");
    assert_eq!(mc.selected(), vec![2, 6]);
    assert!(mc.is_open());
    assert_eq!(app.focused_node(win), Some(search_text));
    assert_eq!(
        app.window(win)
            .expect("win")
            .editor_text(search_text)
            .as_deref(),
        Some("venu")
    );

    let (r0x, r0y) = center_pt(&app, win, row0);
    app.click(win, r0x, r0y);
    app.step_window(win, 16.0).expect("pointer row click");
    assert_eq!(mc.selected(), vec![2, 5, 6]);
    assert_eq!(app.focused_node(win), Some(search_text));
    assert_eq!(
        app.window(win)
            .expect("win")
            .editor_text(search_text)
            .as_deref(),
        Some("venu")
    );

    let long_q = "x".repeat(80);
    {
        let w = app.window_mut(win).expect("win");
        w.set_editor_text_undoable(search_text, &long_q, true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0).expect("long query empty");
    {
        let w = app.window(win).expect("win");
        assert!(visible_rows(w, items_col).is_empty());
        let empty_node = w.children(vp)[1];
        assert!(!w.layout_style(empty_node).expect("empty").is_display_none());
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(mc.selected(), vec![2, 5, 6]);
    {
        let w = app.window_mut(win).expect("win");
        w.set_editor_text_undoable(search_text, "", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("restore list for scroll reset");
    {
        let w = app.window_mut(win).expect("win");
        assert!(w.set_scroll_offset(vp, LogicalPoint::new(px(0.0), px(300.0))));
        w.set_editor_text_undoable(search_text, "okx", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("post-layout multi query resets scroll");
    assert_eq!(app.window(win).expect("win").scroll_offset(vp).y, px(0.0));
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close mc");
    assert!(!mc.is_open());

    let mut mc_pre = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        MultiCombobox::new(bulk_options(100), vec![75])
            .max_popup_height(px(200.0))
            .animate_enter(false)
            .mount(&mut ctx, root)
    };
    app.step_window(win, 16.0).expect("mc_pre mount");
    {
        let w = app.window_mut(win).expect("win");
        assert!(mc_pre.open(w, false));
        let panel = w.top_popup_root().expect("mc_pre panel");
        let (st, _) = find_search_nodes(w, panel);
        w.set_editor_text_undoable(st, "0001", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("pre-layout multi query resets scroll");
    assert!(
        !mc_pre.is_open() || {
            let w = app.window(win).expect("win");
            let panel = w.top_popup_root().expect("mc_pre panel");
            let (_, mvp, _) = find_scroll_area_parts(w, panel);
            w.scroll_offset(mvp).y == px(0.0)
        }
    );
    {
        let w = app.window_mut(win).expect("win");
        let _ = mc_pre.close(w);
    }
    app.step_window(win, 16.0).expect("close mc_pre");

    {
        let w = app.window_mut(win).expect("win");
        assert!(single_sel.open(w, true));
    }
    app.step_window(win, 16.0)
        .expect("single select open at 60");
    assert!(single_sel.is_open());
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0).expect("single select commit 98");
    assert_eq!(single_sel.selected(), Some(98));
    assert!(!single_sel.is_open());

    {
        let w = app.window_mut(win).expect("win");
        assert!(single_sel.set_selected(w, Some(0), &theme));
        assert!(single_sel.open(w, true));
    }
    app.step_window(win, 16.0).expect("single sel open at 0");
    {
        let w = app.window_mut(win).expect("win");
        let sp = w.top_popup_root().expect("single sel panel");
        let (_, svp, _) = find_scroll_area_parts(w, sp);
        assert!(w.set_scroll_offset(svp, LogicalPoint::new(px(0.0), px(900.0))));
    }
    app.step_window(win, 16.0)
        .expect("single sel fallback to list");
    {
        let w = app.window(win).expect("win");
        let sp = w.top_popup_root().expect("single sel panel");
        assert_eq!(w.focused_node(), Some(sp));
    }
    app.key_tap(win, KeyCode::KeyQ, Modifiers::empty());
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("single sel list fallback space commit");
    assert_eq!(single_sel.selected(), Some(0));
    assert!(!single_sel.is_open());

    {
        let w = app.window_mut(win).expect("win");
        assert!(single_sel.set_selected(w, Some(10), &theme));
        assert!(!single_sel.set_selected(w, Some(10), &theme));
        assert!(single_sel.open(w, false));
        assert!(single_sel.set_selected(w, Some(12), &theme));
        assert!(single_sel.set_disabled(w, true, &theme));
        assert!(!single_sel.is_open());
        assert!(single_sel.set_disabled(w, false, &theme));
        single_sel.set_options(w, sample_options(), Some(1), &theme);
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(single_combo.open(w, false));
        let cp = w.top_popup_root().expect("single combo panel");
        let (cst, _) = find_search_nodes(w, cp);
        w.set_editor_text_undoable(cst, "0001", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("pre-layout single combo query resets scroll");
    {
        let w = app.window_mut(win).expect("win");
        let _ = single_combo.close(w);
    }
    app.step_window(win, 16.0).expect("close single combo pre");

    {
        let w = app.window_mut(win).expect("win");
        assert!(single_combo.set_selected(w, Some(0), &theme));
        assert!(single_combo.open(w, false));
    }
    app.step_window(win, 16.0).expect("single combo open at 0");
    {
        let w = app.window_mut(win).expect("win");
        let cp = w.top_popup_root().expect("single combo panel");
        let (_, cvp, _) = find_scroll_area_parts(w, cp);
        assert!(w.set_scroll_offset(cvp, LogicalPoint::new(px(0.0), px(400.0))));
        let (cst, _) = find_search_nodes(w, cp);
        w.set_editor_text_undoable(cst, "004", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("post-layout single combo query resets scroll");
    {
        let w = app.window(win).expect("win");
        let cp = w.top_popup_root().expect("single combo panel");
        let (_, cvp, _) = find_scroll_area_parts(w, cp);
        assert_eq!(w.scroll_offset(cvp).y, px(0.0));
    }
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0).expect("single combo commit 4");
    assert_eq!(single_combo.selected(), Some(4));
    assert!(!single_combo.is_open());

    {
        let w = app.window_mut(win).expect("win");
        assert!(single_combo.open(w, false));
        assert!(single_combo.set_selected(w, Some(5), &theme));
        assert!(single_combo.set_disabled(w, true, &theme));
        assert!(!single_combo.is_open());
        assert!(single_combo.set_disabled(w, false, &theme));
        single_combo.set_options(w, sample_options(), Some(0), &theme);
    }

    let (mut anim_app, anim_win, anim_theme) = {
        let mut a = HeadlessApp::new(HeadlessBackend::Auto);
        let wi = a
            .create_window(
                "anim-select",
                LogicalSize::new(px(400.0), px(300.0)),
                ScaleFactor::ONE,
            )
            .expect("anim win");
        (a, wi, Theme::dark())
    };
    let (mut a_ms, mut a_mc, mut a_s, mut a_c) = {
        let w = anim_app.window_mut(anim_win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&anim_theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        (
            MultiSelect::new(sample_options(), vec![0]).mount(&mut ctx, root),
            MultiCombobox::new(sample_options(), vec![0]).mount(&mut ctx, root),
            Select::new(sample_options(), Some(0)).mount(&mut ctx, root),
            Combobox::new(sample_options(), Some(0)).mount(&mut ctx, root),
        )
    };
    anim_app.step_window(anim_win, 16.0).expect("anim init");
    {
        let w = anim_app.window_mut(anim_win).expect("win");
        assert!(a_ms.open(w, false));
        assert!(a_ms.close(w));
        assert!(a_mc.open(w, false));
        assert!(a_mc.close(w));
        assert!(a_s.open(w, false));
        assert!(a_s.close(w));
        assert!(a_c.open(w, false));
        assert!(a_c.close(w));
    }
    anim_app.step_window(anim_win, 250.0).expect("anim settle");
}

#[test]
fn nested_modal_shell_and_multi_dpi_alignment() {
    let (mut app, win, theme) = make_app(800.0, 600.0, 1.0);
    let modal_btn_clicks = Rc::new(Cell::new(0usize));

    let (modal, ms_in_modal, modal_btn) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let m = ModalShell::new("Nested Picker")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let ms = MultiSelect::new(sample_options(), vec![0, 1])
            .clearable(true)
            .animate_enter(false)
            .mount(&mut ctx, m.body());
        let mc = Rc::clone(&modal_btn_clicks);
        let btn = Button::new("ModalAction")
            .mount_with(&mut ctx, m.body(), move || {
                mc.set(mc.get() + 1);
            })
            .root();
        (m, ms, btn)
    };
    app.step_window(win, 16.0).expect("modal layout");
    assert_eq!(app.focus_trap_depth(win), 1);

    let (mx, my) = center_pt(&app, win, ms_in_modal.root());
    app.click(win, mx, my);
    app.step_window(win, 16.0).expect("open nested multiselect");
    assert!(ms_in_modal.is_open());
    assert_eq!(app.focus_trap_depth(win), 2);

    let (bx, by) = center_pt(&app, win, modal_btn);
    app.click(win, bx, by);
    app.step_window(win, 16.0)
        .expect("outside modal click swallowed");
    assert!(!ms_in_modal.is_open());
    assert_eq!(modal_btn_clicks.get(), 0);
    assert_eq!(app.focus_trap_depth(win), 1);

    app.click(win, mx, my);
    app.step_window(win, 16.0).expect("reopen nested");
    assert_eq!(app.focus_trap_depth(win), 2);
    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0)
        .expect("esc closes only multiselect");
    assert!(!ms_in_modal.is_open());
    assert_eq!(app.focus_trap_depth(win), 1);
    assert!(app.window(win).expect("win").is_alive(modal.panel()));
    assert_eq!(app.focused_node(win), Some(ms_in_modal.root()));

    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("esc closes modal");
    assert_eq!(app.focus_trap_depth(win), 0);

    for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
        let (mut dapp, dwin, dtheme) = make_app(640.0, 480.0, scale);
        let handles = {
            let w = dapp.window_mut(dwin).expect("win");
            let mut ctx = UiContext::new(w, Arc::clone(&dtheme));
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .column()
                    .padding(LogicalEdges::all(px(12.0)))
                    .gap(px(0.0), px(8.0)),
            );
            [
                MultiSelect::new(sample_options(), vec![0, 1, 2])
                    .size(ControlSize::Xs)
                    .clearable(true)
                    .animate_enter(false)
                    .mount(&mut ctx, root),
                MultiSelect::new(sample_options(), vec![0, 1, 2])
                    .size(ControlSize::Sm)
                    .clearable(true)
                    .animate_enter(false)
                    .mount(&mut ctx, root),
                MultiSelect::new(sample_options(), vec![0, 1, 2])
                    .size(ControlSize::Md)
                    .clearable(true)
                    .animate_enter(false)
                    .mount(&mut ctx, root),
            ]
        };
        dapp.step_window(dwin, 16.0).expect("dpi layout");
        for (idx, h) in handles.iter().enumerate() {
            let w = dapp.window(dwin).expect("win");
            let expected_h = [24.0f32, 28.0, 32.0][idx];
            let tr = w.node_screen_rect(h.root());
            assert!((tr.size.height.0 - expected_h).abs() <= 0.5);
            let dev = w.snapped_device_rect(h.root()).expect("snapped trigger");
            assert_eq!(dev[3], (expected_h * scale).round() as i32);
            let (_, _, badge, clr, _) = trigger_parts(w, h.root(), false, true);
            assert!(w.snapped_device_rect(badge).is_some());
            assert!(w.snapped_device_rect(clr.expect("clr")).is_some());
        }
    }
}

#[test]
fn virtualized_2k_pool_ring_recycle_initial_scroll_and_wrap() {
    let (mut app, win, theme) = make_app(720.0, 520.0, 1.0);
    let opts = bulk_options(2000);

    let (mut ms_2k, mut mc_2k) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let ms = MultiSelect::new(opts.clone(), vec![])
            .max_popup_height(px(280.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let mc = MultiCombobox::new(opts, vec![1500])
            .max_popup_height(px(320.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        (ms, mc)
    };
    app.step_window(win, 16.0).expect("init");

    {
        let w = app.window_mut(win).expect("win");
        assert!(ms_2k.open(w, true));
    }
    app.step_window(win, 16.0).expect("ms 2k open");

    let (ms_panel, ms_vp, ms_ic, mounted_count, first_row_id) = {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("ms panel");
        let (_, vp, _) = find_scroll_area_parts(w, panel);
        let ic = w.first_child(vp).expect("items_col");
        let children = w.children(ic);
        assert!(children.len() <= 20);
        assert_eq!(w.scroll_offset(vp).y, px(0.0));
        assert_eq!(w.a11y_label(children[0]), Some("Venue #0000 Spot/Perp"));
        (panel, vp, ic, children.len(), children[0])
    };
    let _ = ms_panel;

    let nodes_after_open = app.window(win).expect("win").live_node_count();
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.step_window(win, 16.0).expect("wrap to 1999");
    {
        let w = app.window(win).expect("win");
        assert_eq!(w.live_node_count(), nodes_after_open);
        assert_eq!(w.children(ms_ic).len(), mounted_count);
        assert!(w.scroll_offset(ms_vp).y.0 > 50_000.0);
        let vis = visible_rows(w, ms_ic);
        assert!(
            vis.iter()
                .any(|&r| w.a11y_label(r) == Some("Venue #1999 Spot/Perp"))
        );
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0).expect("toggle 1999");
    assert_eq!(ms_2k.selected(), vec![1999]);

    let vp_pt = center_pt(&app, win, ms_vp);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(vp_pt.0), px(vp_pt.1)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-60_000.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("scroll back to top");
    {
        let w = app.window(win).expect("win");
        assert_eq!(w.scroll_offset(ms_vp).y, px(0.0));
        assert_eq!(w.first_child(ms_ic), Some(first_row_id));
        assert_eq!(w.a11y_label(first_row_id), Some("Venue #0000 Spot/Perp"));
        assert_eq!(w.live_node_count(), nodes_after_open);
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(ms_2k.close(w));
        assert!(mc_2k.open(w, false));
    }
    app.step_window(win, 16.0).expect("mc 2k open at 1500");
    {
        let w = app.window(win).expect("win");
        let panel = w.top_popup_root().expect("mc panel");
        let (_, vp, _) = find_scroll_area_parts(w, panel);
        let ic = w.first_child(vp).expect("ic");
        assert!(w.children(ic).len() <= 20);
        assert!(w.scroll_offset(vp).y.0 > 40_000.0);
        let vis = visible_rows(w, ic);
        let row_1500 = vis
            .into_iter()
            .find(|&r| w.a11y_label(r) == Some("Venue #1500 Spot/Perp"))
            .expect("row 1500 visible on initial open");
        assert_eq!(
            w.visual_style(row_check_icon(w, row_1500))
                .expect("chk 1500")
                .opacity,
            1.0
        );
    }
}

#[test]
fn combobox_and_multi_combobox_reveal_selected_after_clearing_empty_filter() {
    let (mut app, win, theme) = make_app(720.0, 520.0, 1.0);
    let opts = bulk_options(2000);
    let (mut mc, mut cb) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let mc = MultiCombobox::new(opts.clone(), vec![1500])
            .max_popup_height(px(320.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let cb = Combobox::new(opts, Some(1500))
            .max_popup_height(px(320.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        (mc, cb)
    };
    app.step_window(win, 16.0).expect("init");

    {
        let w = app.window_mut(win).expect("win");
        assert!(mc.open(w, false));
    }
    app.step_window(win, 16.0).expect("mc open");
    let (mc_vp, mc_ic, mc_st, mc_clr) = {
        let w = app.window(win).expect("win");
        let p = w.top_popup_root().expect("mc panel");
        let (_, vp, _) = find_scroll_area_parts(w, p);
        let ic = w.first_child(vp).expect("ic");
        let (st, clr) = find_search_nodes(w, p);
        (vp, ic, st, clr)
    };
    {
        let w = app.window_mut(win).expect("win");
        w.set_editor_text_undoable(mc_st, "no_match_zzz", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0).expect("mc filter empty");
    let (mc_cx, mc_cy) = center_pt(&app, win, mc_clr);
    app.click(win, mc_cx, mc_cy);
    app.step_window(win, 16.0).expect("mc clear filter");
    {
        let w = app.window(win).expect("win");
        assert!(w.scroll_offset(mc_vp).y.0 > 40_000.0);
        assert!(
            visible_rows(w, mc_ic)
                .into_iter()
                .any(|r| w.a11y_label(r) == Some("Venue #1500 Spot/Perp"))
        );
    }

    {
        let w = app.window_mut(win).expect("win");
        assert!(mc.close(w));
        assert!(cb.open(w, false));
    }
    app.step_window(win, 16.0).expect("cb open");
    let (cb_vp, cb_ic, cb_st, cb_clr) = {
        let w = app.window(win).expect("win");
        let p = w.top_popup_root().expect("cb panel");
        let (_, vp, _) = find_scroll_area_parts(w, p);
        let ic = w.first_child(vp).expect("ic");
        let (st, clr) = find_search_nodes(w, p);
        (vp, ic, st, clr)
    };
    {
        let w = app.window_mut(win).expect("win");
        w.set_editor_text_undoable(cb_st, "no_match_zzz", true);
    }
    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.step_window(win, 16.0).expect("cb filter empty");
    let (cb_cx, cb_cy) = center_pt(&app, win, cb_clr);
    app.click(win, cb_cx, cb_cy);
    app.step_window(win, 16.0).expect("cb clear filter");
    {
        let w = app.window(win).expect("win");
        assert!(w.scroll_offset(cb_vp).y.0 > 40_000.0);
        assert!(
            visible_rows(w, cb_ic)
                .into_iter()
                .any(|r| w.a11y_label(r) == Some("Venue #1500 Spot/Perp"))
        );
    }
}
