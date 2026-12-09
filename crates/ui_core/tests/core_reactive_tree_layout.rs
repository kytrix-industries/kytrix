use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ui_core::{
    color::{Color, ColorSpace},
    layout::{LayoutStore, NoopMeasurer},
    math::{LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::{
        InheritValue, InheritedPatch, LayoutStyle, VisualStyle, cascade::resolve_dirty_subtrees,
    },
    tree::{
        DomTree, FenwickExtents, NodeKind, ScrollAxes, ScrollStore, TextNodeId, VirtualListState,
        WindowId,
    },
};

#[test]
fn reactive_signal_diamond_memo_glitch_free_and_scope_recycle() {
    let mut rt = ReactiveRuntime::new();
    let root = rt.create_scope(None);
    let source = rt.create_signal_scoped(10i32, Some(root));
    let left = rt.create_memo(
        move |cx| cx.read(source).copied().unwrap_or(0) * 2,
        Some(root),
    );
    let right = rt.create_memo(
        move |cx| cx.read(source).copied().unwrap_or(0) + 5,
        Some(root),
    );
    let eval_count = Arc::new(AtomicUsize::new(0));
    let eval_clone = Arc::clone(&eval_count);
    let sum = rt.create_memo(
        move |cx| {
            eval_clone.fetch_add(1, Ordering::SeqCst);
            cx.read_memo(left).copied().unwrap_or(0) + cx.read_memo(right).copied().unwrap_or(0)
        },
        Some(root),
    );

    assert_eq!(rt.read_memo(sum).copied(), Some(35));
    assert_eq!(eval_count.load(Ordering::SeqCst), 1);

    rt.batch(|rt| {
        rt.write(source, 20);
        rt.write(source, 30);
    });

    assert_eq!(rt.read_memo(sum).copied(), Some(95));
    assert_eq!(eval_count.load(Ordering::SeqCst), 2);

    for i in 0..200 {
        let child = rt.create_scope(Some(root));
        assert_eq!(rt.scope_parent(child), Some(root));
        let s = rt.create_signal_scoped(i, Some(child));
        assert_eq!(rt.read_untracked(s).copied(), Some(i));
        rt.dispose_scope(child);
        assert_eq!(rt.read_untracked(s), None);
    }
}

#[test]
fn color_oklab_and_nan_safety() {
    let red = Color::rgb8(255, 0, 0);
    let blue = Color::rgb8(0, 0, 255);
    let mid = red.lerp(blue, 0.5, ColorSpace::Oklab);
    let rgba = mid.to_srgb_u8();
    assert_eq!(rgba[3], 255);
    assert!(rgba[0] > 50 && rgba[2] > 50);

    let nan_safe = red.with_opacity(f32::NAN);
    assert_eq!(nan_safe.alpha(), 0.0);
    assert!(nan_safe.is_transparent());
}

#[test]
fn layout_local_relayout_boundary_and_physical_edge_snapping() {
    let mut app = ui_core::app::App::new();
    let wid = app.create_window(
        "test",
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::new(1.25),
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let _ = tree.set_layout_style(root, Arc::new(LayoutStyle::default().row().fill()));

    let left_panel = tree
        .create_node(
            root,
            NodeKind::Box,
            Arc::new(
                LayoutStyle::default()
                    .column()
                    .size(px(300.0), px(600.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let right_panel = tree
        .create_node(
            root,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().column().size(px(500.0), px(600.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner = tree
        .create_node(
            left_panel,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().size(px(120.0), px(40.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    let mut measurer = NoopMeasurer;
    let first = layout.compute(
        &mut tree,
        &mut scroll,
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::new(1.25),
        &mut measurer,
    );
    assert_eq!(first.roots_computed, 1);

    let g_left = tree.geometry(left_panel).unwrap();
    let g_right = tree.geometry(right_panel).unwrap();
    assert_eq!(g_left.device_rect.x1.0, g_right.device_rect.x0.0);

    let _ = tree.set_layout_style(
        inner,
        Arc::new(LayoutStyle::default().size(px(180.0), px(50.0))),
    );
    let second = layout.compute(
        &mut tree,
        &mut scroll,
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::new(1.25),
        &mut measurer,
    );
    assert_eq!(second.local_boundary_runs, 1);
    assert_eq!(
        tree.geometry(inner).unwrap().local_rect.size.width,
        px(180.0)
    );
}

#[test]
fn style_cascade_dirty_subtree_and_hidden_text_recovery() {
    let mut app = ui_core::app::App::new();
    let wid = app.create_window(
        "cascade",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let hidden_box = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_arc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let _ = tree.set_inherited_patch(
        hidden_box,
        InheritedPatch {
            visible: InheritValue::Value(false),
            ..Default::default()
        },
    );
    let _ = resolve_dirty_subtrees(&mut tree);
    let text_child = tree
        .create_node(
            hidden_box,
            NodeKind::Text(TextNodeId(1)),
            LayoutStyle::default_arc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let _ = resolve_dirty_subtrees(&mut tree);

    let _ = tree.set_inherited_patch(
        root,
        InheritedPatch {
            font_size: InheritValue::Value(px(22.0)),
            ..Default::default()
        },
    );
    let _ = resolve_dirty_subtrees(&mut tree);
    assert_eq!(
        tree.inherited_style(text_child).unwrap().font_size,
        px(22.0)
    );
    assert!(tree.rare(text_child).is_some_and(|r| r.hidden_text_stale));

    let _ = tree.set_inherited_patch(
        hidden_box,
        InheritedPatch {
            visible: InheritValue::Value(true),
            ..Default::default()
        },
    );
    let _ = resolve_dirty_subtrees(&mut tree);
    assert!(!tree.rare(text_child).is_some_and(|r| r.hidden_text_stale));
}

#[test]
fn fenwick_virtual_list_and_scroll_inertia() {
    let mut fenwick = FenwickExtents::from_slice(&[20.0; 10_000]);
    assert!((fenwick.total() - 200_000.0).abs() < 1e-3);
    fenwick.set(5, 50.0);
    assert!((fenwick.total() - 200_030.0).abs() < 1e-3);
    assert_eq!(fenwick.find_index(100.0), 5);

    let vlist = VirtualListState::uniform(100_000, px(24.0), 2);
    let range = vlist.compute_visible_range(px(2400.0), px(240.0));
    assert!(range.len() < 30);
    assert!(range.start <= 100 && range.end >= 110);

    let mut app = ui_core::app::App::new();
    let wid: WindowId = app.create_window(
        "scroll",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let tree = DomTree::new(wid);
    let root = tree.root();
    let mut store = ScrollStore::new();
    store.set_scroll(root, ScrollAxes::Both);
    {
        let st = store.get_mut(root).unwrap();
        st.viewport = LogicalSize::new(px(400.0), px(300.0));
        st.content = LogicalSize::new(px(1200.0), px(1200.0));
        st.inertia.start(400.0, 0.0, ScrollAxes::Both);
    }
    let moved = store.step_inertia(1.0 / 60.0);
    assert_eq!(moved, vec![root]);
    assert!(store.offset(root).x.value() > 0.0);
    assert_eq!(store.offset(root).y.value(), 0.0);
}

#[test]
fn dynamic_display_none_and_child_replacement_invalidates_layout_caches() {
    let mut app = ui_core::app::App::new();
    let wid = app.create_window(
        "dynamic_layout",
        LogicalSize::new(px(640.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let win = app.window_mut(wid).unwrap();
    let root = win.tree.root();
    let _ = win
        .tree
        .set_layout_style(root, Arc::new(LayoutStyle::default().column().fill()));

    let wrapper = win
        .tree
        .create_node(
            root,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().column().flex_grow(1.0).fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let mut hidden_style = LayoutStyle::default().column().flex_grow(1.0);
    hidden_style.taffy.display = taffy::Display::None;
    let hidden = win
        .tree
        .create_node(
            wrapper,
            NodeKind::Box,
            Arc::new(hidden_style),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_row = win
        .tree
        .create_node(
            hidden,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().row().height(px(28.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_cell = win
        .tree
        .create_node(
            inner_row,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().flex_grow(1.0).height(px(24.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let mut measurer = NoopMeasurer;
    let viewport = LogicalSize::new(px(640.0), px(400.0));
    let _ = win.layout.compute(
        &mut win.tree,
        &mut win.scroll,
        viewport,
        ScaleFactor::ONE,
        &mut measurer,
    );
    assert_eq!(
        win.tree.geometry(hidden).unwrap().local_rect.size.width,
        px(0.0)
    );
    assert_eq!(
        win.tree.geometry(inner_cell).unwrap().local_rect.size.width,
        px(0.0)
    );

    let _ = win.tree.set_layout_style(
        hidden,
        Arc::new(LayoutStyle::default().column().flex_grow(1.0)),
    );
    let _ = win.layout.compute(
        &mut win.tree,
        &mut win.scroll,
        viewport,
        ScaleFactor::ONE,
        &mut measurer,
    );
    assert!(
        win.tree
            .geometry(hidden)
            .unwrap()
            .local_rect
            .size
            .width
            .value()
            >= 600.0
    );
    assert!(
        win.tree
            .geometry(inner_row)
            .unwrap()
            .local_rect
            .size
            .height
            .value()
            >= 27.0
    );
    assert!(
        win.tree
            .geometry(inner_cell)
            .unwrap()
            .local_rect
            .size
            .width
            .value()
            >= 600.0
    );

    win.remove_node(inner_row);
    let replacement = win
        .tree
        .create_node(
            hidden,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().row().height(px(36.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let replacement_cell = win
        .tree
        .create_node(
            replacement,
            NodeKind::Box,
            Arc::new(LayoutStyle::default().flex_grow(1.0).height(px(36.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let _ = win.layout.compute(
        &mut win.tree,
        &mut win.scroll,
        viewport,
        ScaleFactor::ONE,
        &mut measurer,
    );
    let rect = win.tree.geometry(replacement_cell).unwrap().local_rect;
    assert!(rect.size.width.value() >= 600.0);
    assert!((rect.size.height.value() - 36.0).abs() < 1.0);
}
