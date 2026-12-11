use std::rc::Rc;

use ui_core::{
    color::{Color, ColorSpace},
    layout::LayoutStore,
    math::{LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::{InheritValue, InheritedPatch, LayoutStyle, VisualStyle, resolve_dirty_subtrees},
    tree::{DomTree, NodeKind, ScrollAxes, ScrollStore, TextNodeId, VirtualListState, WindowId},
};

#[test]
fn reactive_signal_generation_safety_and_scope_recycle() {
    let mut rt = ReactiveRuntime::new();
    let root = rt.create_scope(None);
    let source = rt.create_signal_scoped(10i32, Some(root));
    assert_eq!(rt.read(source).copied(), Some(10));
    assert!(rt.write(source, 20));
    assert!(!rt.write(source, 20));
    assert_eq!(rt.read_untracked(source).copied(), Some(20));
    assert!(rt.update(source, |v| {
        *v += 10;
        true
    }));
    assert_eq!(rt.read(source).copied(), Some(30));

    for i in 0..200 {
        let child = rt.create_scope(Some(root));
        assert_eq!(rt.scope_parent(child), Some(root));
        let s = rt.create_signal_scoped(i, Some(child));
        assert_eq!(rt.read_untracked(s).copied(), Some(i));
        rt.dispose_scope(child);
        assert_eq!(rt.read_untracked(s), None);
        assert!(!rt.is_signal_alive(s.id()));
        assert!(!rt.is_scope_alive(child));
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
    let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().row().fill()));

    let left_panel = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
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
            Rc::new(LayoutStyle::default().column().size(px(500.0), px(600.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner = tree
        .create_node(
            left_panel,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(120.0), px(40.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    let mut measurer = |_: &DomTree,
                        _: ui_core::tree::NodeId,
                        _: NodeKind,
                        k: taffy::Size<Option<f32>>,
                        _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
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
    assert_eq!(g_left.device_rect[2], g_right.device_rect[0]);

    let _ = tree.set_layout_style(
        inner,
        Rc::new(LayoutStyle::default().size(px(180.0), px(50.0))),
    );
    let second = layout.compute(
        &mut tree,
        &mut scroll,
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::new(1.25),
        &mut measurer,
    );
    assert_eq!(second.roots_computed, 1);
    assert_eq!(second.nodes_snapped, 1);
    assert!(second.cache_misses <= 3);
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
            LayoutStyle::default_rc(),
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
            LayoutStyle::default_rc(),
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
fn uniform_virtual_list_and_scroll_clamp() {
    let vlist = VirtualListState::uniform(100_000, px(24.0), 2);
    assert!((vlist.total_height().value() - 2_400_000.0).abs() < 1e-2);
    assert_eq!(vlist.index_at(px(240.0)), 10);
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
    let st = store.get_mut(root).unwrap();
    st.viewport = LogicalSize::new(px(400.0), px(300.0));
    st.content = LogicalSize::new(px(1200.0), px(1200.0));
    let consumed = st.apply_delta(ui_core::math::LogicalPoint::new(px(120.0), px(0.0)));
    assert_eq!(consumed.x, px(120.0));
    assert_eq!(store.offset(root).x.value(), 120.0);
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
        .set_layout_style(root, Rc::new(LayoutStyle::default().column().fill()));

    let wrapper = win
        .tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().column().flex_grow(1.0).fill()),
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
            Rc::new(hidden_style),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_row = win
        .tree
        .create_node(
            hidden,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row().height(px(28.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_cell = win
        .tree
        .create_node(
            inner_row,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().flex_grow(1.0).height(px(24.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let mut measurer = |_: &DomTree,
                        _: ui_core::tree::NodeId,
                        _: NodeKind,
                        k: taffy::Size<Option<f32>>,
                        _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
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
        Rc::new(LayoutStyle::default().column().flex_grow(1.0)),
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
            Rc::new(LayoutStyle::default().row().height(px(36.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let replacement_cell = win
        .tree
        .create_node(
            replacement,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().flex_grow(1.0).height(px(36.0))),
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
