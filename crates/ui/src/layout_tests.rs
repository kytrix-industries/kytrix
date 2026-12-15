use std::{cell::Cell, hint::black_box, rc::Rc, sync::Arc};

use ahash::AHashMap;
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    animation::{
        AnimationTimeline, Easing, MotionTable, NodeMotionSnapshot, PropertyKind, RepeatMode,
        TransitionCurve,
    },
    app::App,
    color::{Color, nth_root, pow_u32},
    error::NodeError,
    layout::{LayoutStore, scale_taffy_style, snap_centered_icon_px},
    math::{
        Affine2D, CornerRadii, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2,
        normalize_corner_radii, px, scale_logical_length, snap_box_edges, snap_hairline_px,
    },
    reactive::{GenSlab, ReactiveRuntime},
    style::{
        Clip, Cursor, InheritValue, InheritedPatch, InheritedStyle, LayoutStyle, VisualStyle,
        resolve_dirty_subtrees,
    },
    tree::{
        DirtyFlags, DomTree, Hitbox, HitboxList, LayoutGeometry, NodeId, NodeKind, ScrollAxes,
        ScrollState, ScrollStore, TextNodeId, VirtualListState, WindowId,
    },
};

#[derive(Clone, Debug)]
enum TreeOp {
    Create(usize, bool),
    Reparent(usize, usize),
    Remove(usize),
    SetPatch {
        idx: usize,
        cursor: Option<InheritValue<Cursor>>,
        enabled: Option<InheritValue<bool>>,
        visible: Option<InheritValue<bool>>,
        fg_r: Option<u8>,
        merge: bool,
    },
    SetSize(usize, f32, f32),
    Resolve,
}

fn arb_inherit_bool() -> impl Strategy<Value = Option<InheritValue<bool>>> {
    prop_oneof![
        Just(None),
        Just(Some(InheritValue::Unset)),
        Just(Some(InheritValue::Inherit)),
        Just(Some(InheritValue::Value(true))),
        Just(Some(InheritValue::Value(false))),
    ]
}

fn arb_inherit_cursor() -> impl Strategy<Value = Option<InheritValue<Cursor>>> {
    prop_oneof![
        Just(None),
        Just(Some(InheritValue::Unset)),
        Just(Some(InheritValue::Inherit)),
        Just(Some(InheritValue::Value(Cursor::Pointer))),
        Just(Some(InheritValue::Value(Cursor::NotAllowed))),
    ]
}

fn arb_tree_op() -> impl Strategy<Value = TreeOp> {
    prop_oneof![
        4 => (0usize..32, any::<bool>()).prop_map(|(p, t)| TreeOp::Create(p, t)),
        2 => (0usize..32, 0usize..32).prop_map(|(a, b)| TreeOp::Reparent(a, b)),
        1 => (0usize..32).prop_map(TreeOp::Remove),
        3 => (
            0usize..32,
            arb_inherit_cursor(),
            arb_inherit_bool(),
            arb_inherit_bool(),
            prop::option::of(any::<u8>()),
            any::<bool>()
        ).prop_map(|(idx, cursor, enabled, visible, fg_r, merge)| TreeOp::SetPatch {
            idx,
            cursor,
            enabled,
            visible,
            fg_r,
            merge,
        }),
        2 => (0usize..32, 0.0f32..120.0f32, 0.0f32..80.0f32)
            .prop_map(|(i, w, h)| TreeOp::SetSize(i, w, h)),
        2 => Just(TreeOp::Resolve),
    ]
}

fn verify_tree_invariants(tree: &DomTree) {
    let mut visited = 0usize;
    let mut stack = vec![tree.root()];
    let mut seen = ahash::AHashSet::new();
    while let Some(n) = stack.pop() {
        assert!(seen.insert(n), "cycle detected");
        assert!(tree.is_alive(n));
        visited += 1;
        let kids = tree.children_slice(n);
        assert_eq!(tree.child_count(n), kids.len());
        assert_eq!(tree.first_child(n), kids.first().copied());
        for (i, &c) in kids.iter().enumerate() {
            assert_eq!(tree.parent(c), Some(n));
            assert_eq!(tree.next_sibling(c), kids.get(i + 1).copied());
            stack.push(c);
        }
    }
    assert_eq!(visited, tree.live_count());
}

fn full_dfs_inherited(
    tree: &DomTree,
    patches: &AHashMap<NodeId, InheritedPatch>,
) -> AHashMap<NodeId, InheritedStyle> {
    let mut out = AHashMap::new();
    let mut stack = vec![(tree.root(), InheritedStyle::root_default())];
    while let Some((n, pstyle)) = stack.pop() {
        let patch = patches.get(&n).cloned().unwrap_or_default();
        let next = InheritedStyle::derive(&pstyle, &patch);
        out.insert(n, (*next).clone());
        for &c in tree.children_slice(n) {
            stack.push((c, std::sync::Arc::clone(&next)));
        }
    }
    out
}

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
fn color_linear_lerp_and_nan_safety() {
    let red = Color::rgb8(255, 0, 0);
    let blue = Color::rgb8(0, 0, 255);
    let mid = red.lerp(blue, 0.5);
    assert_eq!(mid.to_srgb_u8(), [188, 0, 188, 255]);

    let nan_safe = red.with_opacity(f32::NAN);
    assert_eq!(nan_safe.alpha(), 0.0);
    assert!(nan_safe.is_transparent());
}

#[test]
fn layout_local_relayout_boundary_and_physical_edge_snapping() {
    let mut app = App::new();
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
                        _: NodeId,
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
    let mut app = App::new();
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

    let mut app = App::new();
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
    let consumed = st.apply_delta(LogicalPoint::new(px(120.0), px(0.0)));
    assert_eq!(consumed.x, px(120.0));
    assert_eq!(store.offset(root).x.value(), 120.0);
    assert_eq!(store.offset(root).y.value(), 0.0);
}

#[test]
fn dynamic_display_none_and_child_replacement_invalidates_layout_caches() {
    let mut app = App::new();
    let wid = app.create_window(
        "dynamic_layout",
        LogicalSize::new(px(640.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    let root = tree.root();
    let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().column().fill()));

    let wrapper = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().column().flex_grow(1.0).fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let mut hidden_style = LayoutStyle::default().column().flex_grow(1.0);
    hidden_style.taffy.display = taffy::Display::None;
    let hidden = tree
        .create_node(
            wrapper,
            NodeKind::Box,
            Rc::new(hidden_style),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_row = tree
        .create_node(
            hidden,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row().height(px(28.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_cell = tree
        .create_node(
            inner_row,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().flex_grow(1.0).height(px(24.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let mut measurer = |_: &DomTree,
                        _: NodeId,
                        _: NodeKind,
                        k: taffy::Size<Option<f32>>,
                        _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
    let viewport = LogicalSize::new(px(640.0), px(400.0));
    let _ = layout.compute(
        &mut tree,
        &mut scroll,
        viewport,
        ScaleFactor::ONE,
        &mut measurer,
    );
    assert_eq!(
        tree.geometry(hidden).unwrap().local_rect.size.width,
        px(0.0)
    );
    assert_eq!(
        tree.geometry(inner_cell).unwrap().local_rect.size.width,
        px(0.0)
    );

    let _ = tree.set_layout_style(
        hidden,
        Rc::new(LayoutStyle::default().column().flex_grow(1.0)),
    );
    let _ = layout.compute(
        &mut tree,
        &mut scroll,
        viewport,
        ScaleFactor::ONE,
        &mut measurer,
    );
    assert!(tree.geometry(hidden).unwrap().local_rect.size.width.value() >= 600.0);
    assert!(
        tree.geometry(inner_row)
            .unwrap()
            .local_rect
            .size
            .height
            .value()
            >= 27.0
    );
    assert!(
        tree.geometry(inner_cell)
            .unwrap()
            .local_rect
            .size
            .width
            .value()
            >= 600.0
    );

    for removed in tree.remove_subtree(inner_row).unwrap() {
        layout.remove_node(removed);
        scroll.remove_node(removed);
    }
    let replacement = tree
        .create_node(
            hidden,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row().height(px(36.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let replacement_cell = tree
        .create_node(
            replacement,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().flex_grow(1.0).height(px(36.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let _ = layout.compute(
        &mut tree,
        &mut scroll,
        viewport,
        ScaleFactor::ONE,
        &mut measurer,
    );
    let rect = tree.geometry(replacement_cell).unwrap().local_rect;
    assert!(rect.size.width.value() >= 600.0);
    assert!((rect.size.height.value() - 36.0).abs() < 1.0);
}

#[test]
fn reactive_generational_aba_and_scope_reclamation_proof() {
    let mut rt = ReactiveRuntime::new();
    let mut stale_ids = Vec::new();
    for round in 0u32..500u32 {
        let sc = rt.create_scope(None);
        let child_sc = rt.create_scope(Some(sc));
        assert_eq!(rt.scope_parent(child_sc), Some(sc));
        let s1 = rt.create_signal_scoped(round, Some(sc));
        let s2 = rt.create_signal_scoped(round.wrapping_mul(3), Some(child_sc));
        assert_eq!(rt.read(s1).copied(), Some(round));
        assert!(rt.write(s1, round + 1));
        assert!(!rt.write(s1, round + 1));
        assert_eq!(rt.read_untracked(s2).copied(), Some(round.wrapping_mul(3)));
        rt.dispose_scope(sc);
        assert!(!rt.is_scope_alive(sc));
        assert!(!rt.is_scope_alive(child_sc));
        assert!(!rt.is_signal_alive(s1.id()));
        assert!(!rt.is_signal_alive(s2.id()));
        stale_ids.push(s1);
    }
    let live = rt.create_signal(999_999u32);
    for old in stale_ids {
        assert_eq!(rt.read(old), None);
        assert!(!rt.write(old, 123));
    }
    assert_eq!(rt.read(live).copied(), Some(999_999));
}

#[test]
fn cross_window_node_rejection_and_equal_style_no_dirty() {
    let mut app = App::new();
    let w1 = app.create_window(
        "w1",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let w2 = app.create_window(
        "w2",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let mut t1 = DomTree::new(w1);
    let mut t2 = DomTree::new(w2);
    let n2 = t2
        .create_node(
            t2.root(),
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    assert_eq!(t1.validate(n2), Err(NodeError::WindowMismatch));
    assert!(!t1.is_alive(n2));
    assert_eq!(t1.reparent(n2, t1.root()), Err(NodeError::WindowMismatch));

    let n1 = t1
        .create_node(
            t1.root(),
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    t1.clear_all_dirty_queues();
    assert!(!t1.set_layout_style(n1, LayoutStyle::default_rc()).unwrap());
    assert!(!t1.set_visual_style(n1, VisualStyle::default_arc()).unwrap());
    assert!(!t1.dirty.layout_dirty && !t1.dirty.paint_dirty);

    t1.merge_inherited_patch(
        n1,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    )
    .unwrap();
    t1.merge_inherited_patch(
        n1,
        InheritedPatch {
            cursor: InheritValue::Value(Cursor::NotAllowed),
            ..Default::default()
        },
    )
    .unwrap();
    resolve_dirty_subtrees(&mut t1);
    let inh = t1.inherited_style(n1).unwrap();
    assert!(!inh.enabled && inh.cursor == Cursor::NotAllowed);
}

proptest! {
    #[test]
    fn prop_scale_logical_length_odd_symmetry_and_hairline(
        x in -10_000.0f32..10_000.0f32,
        dpr in prop_oneof![Just(0.5f32), Just(1.0), Just(1.25), Just(1.5), Just(1.75), Just(2.0), Just(3.0)],
    ) {
        let pos = scale_logical_length(x, dpr);
        let neg = scale_logical_length(-x, dpr);
        prop_assert!((pos + neg).abs() <= 1e-6);
        if x > 0.0 {
            let h = snap_hairline_px(x, dpr);
            prop_assert!(h.is_finite() && h >= 0.0);
            if (dpr - 1.0).abs() > 1e-4 {
                prop_assert!(h >= 1.0 && (h - h.round()).abs() <= 1e-6);
            }
        }
    }

    #[test]
    fn prop_tree_cascade_and_layout_differential_oracle(
        ops in prop::collection::vec(arb_tree_op(), 1..60),
        dpr in prop_oneof![Just(1.0f32), Just(1.25), Just(1.5), Just(2.0)],
    ) {
        let mut app = App::new();
        let wid = app.create_window("t", LogicalSize::new(px(400.0), px(300.0)), ScaleFactor::ONE);
        let mut tree = DomTree::new(wid);
        let mut patches: AHashMap<NodeId, InheritedPatch> = AHashMap::new();
        let mut handles = vec![tree.root()];
        let mut layout = LayoutStore::new();
        let mut scroll = ScrollStore::new();
        scroll.set_scroll(tree.root(), ScrollAxes::Both);
        let vp = LogicalSize::new(px(400.0), px(300.0));
        let sf = ScaleFactor::new(dpr);

        for op in ops {
            match op {
                TreeOp::Create(pi, is_text) => {
                    let p = handles[pi % handles.len()];
                    let kind = if is_text {
                        NodeKind::Text(TextNodeId(handles.len() as u32))
                    } else {
                        NodeKind::Box
                    };
                    if let Ok(id) = tree.create_node(
                        p,
                        kind,
                        Rc::new(LayoutStyle::default().size(px(24.0), px(16.0))),
                        VisualStyle::default_arc(),
                    ) {
                        handles.push(id);
                    }
                }
                TreeOp::Reparent(ci, pi) => {
                    let (c, p) = (handles[ci % handles.len()], handles[pi % handles.len()]);
                    let _ = tree.reparent(c, p);
                }
                TreeOp::Remove(i) => {
                    let n = handles[i % handles.len()];
                    if let Ok(removed) = tree.remove_subtree(n) {
                        for r in removed {
                            patches.remove(&r);
                            layout.remove_node(r);
                            scroll.remove_node(r);
                        }
                    }
                }
                TreeOp::SetPatch { idx, cursor, enabled, visible, fg_r, merge } => {
                    let n = handles[idx % handles.len()];
                    if tree.is_alive(n) {
                        let p = InheritedPatch {
                            cursor: cursor.unwrap_or(InheritValue::Unset),
                            enabled: enabled.unwrap_or(InheritValue::Unset),
                            visible: visible.unwrap_or(InheritValue::Unset),
                            foreground: fg_r.map_or(InheritValue::Unset, |r| {
                                InheritValue::Value(Color::rgb8(r, 128, 200))
                            }),
                            ..Default::default()
                        };
                        if merge {
                            let _ = tree.merge_inherited_patch(n, p.clone());
                            patches.entry(n).or_default().merge(&p);
                        } else {
                            let _ = tree.set_inherited_patch(n, p.clone());
                            patches.insert(n, p);
                        }
                    }
                }
                TreeOp::SetSize(i, w, h) => {
                    let n = handles[i % handles.len()];
                    if tree.is_alive(n) && n != tree.root() {
                        let _ = tree.set_layout_style(
                            n,
                            Rc::new(LayoutStyle::default().size(px(w), px(h))),
                        );
                    }
                }
                TreeOp::Resolve => {
                    resolve_dirty_subtrees(&mut tree);
                    let _ = layout.compute(&mut tree, &mut scroll, vp, sf, |_, _, _, _, _| {
                        LogicalSize::new(px(18.0), px(12.0))
                    });
                }
            }
            verify_tree_invariants(&tree);
        }

        resolve_dirty_subtrees(&mut tree);
        let expected = full_dfs_inherited(&tree, &patches);
        for (&n, exp) in &expected {
            prop_assert_eq!(tree.inherited_style(n).map(|a| a.as_ref()), Some(exp));
        }

        let _ = layout.compute(&mut tree, &mut scroll, vp, sf, |_, _, _, _, _| {
            LogicalSize::new(px(18.0), px(12.0))
        });
        let mut inc_geoms = AHashMap::new();
        for &n in expected.keys() {
            let g = tree.geometry(n).unwrap();
            prop_assert!(g.physical_rect.iter().all(|v| v.is_finite()));
            prop_assert!(g.physical_rect[2] >= 0.0 && g.physical_rect[3] >= 0.0);
            inc_geoms.insert(n, g);
        }

        let mut fresh_layout = LayoutStore::new();
        tree.mark_dirty(tree.root(), DirtyFlags::LAYOUT);
        let _ = fresh_layout.compute(&mut tree, &mut scroll, vp, sf, |_, _, _, _, _| {
            LogicalSize::new(px(18.0), px(12.0))
        });
        for (&n, g_inc) in &inc_geoms {
            let g_full = tree.geometry(n).unwrap();
            prop_assert_eq!(g_inc.device_rect, g_full.device_rect);
        }
        let st = scroll.get(tree.root()).unwrap();
        let mx = st.max_offset();
        prop_assert!(st.offset.x.0 >= 0.0 && st.offset.x.0 <= mx.x.0 + 1e-4);
        prop_assert!(st.offset.y.0 >= 0.0 && st.offset.y.0 <= mx.y.0 + 1e-4);
    }

    #[test]
    fn prop_layout_adversarial_leaf_measurer_never_poisons(
        mw in prop_oneof![any::<f32>(), Just(f32::NAN), Just(f32::INFINITY), Just(-50.0f32)],
        mh in prop_oneof![any::<f32>(), Just(f32::NAN), Just(f32::NEG_INFINITY), Just(-10.0f32)],
    ) {
        let mut app = App::new();
        let wid = app.create_window("m", LogicalSize::new(px(300.0), px(200.0)), ScaleFactor::ONE);
        let mut tree = DomTree::new(wid);
        let root = tree.root();
        let leaf = tree
            .create_node(
                root,
                NodeKind::Text(TextNodeId(1)),
                LayoutStyle::default_rc(),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let mut layout = LayoutStore::new();
        let mut scroll = ScrollStore::new();
        let _ = layout.compute(
            &mut tree,
            &mut scroll,
            LogicalSize::new(px(300.0), px(200.0)),
            ScaleFactor::new(1.25),
            |_, _, _, _, _| LogicalSize::new(px(mw), px(mh)),
        );
        prop_assert!(!tree.dirty.layout_dirty);
        let g = tree.geometry(leaf).unwrap();
        prop_assert!(g.physical_rect.iter().all(|v| v.is_finite()));
        prop_assert!(g.physical_rect[2] >= 0.0 && g.physical_rect[3] >= 0.0);
    }

    #[test]
    fn prop_scroll_state_bounds_shrink_and_orthogonal_axis(
        cw in -100.0f32..2000.0f32,
        ch in -100.0f32..2000.0f32,
        vw in 0.0f32..1000.0f32,
        vh in 0.0f32..1000.0f32,
        dx in prop_oneof![-500.0f32..500.0f32, Just(f32::NAN), Just(f32::INFINITY)],
        dy in prop_oneof![-500.0f32..500.0f32, Just(f32::NAN), Just(f32::NEG_INFINITY)],
    ) {
        let mut st = ScrollState::new(ScrollAxes::Vertical);
        st.content = LogicalSize::new(px(cw), px(ch));
        st.viewport = LogicalSize::new(px(vw), px(vh));
        st.offset = LogicalPoint::new(px(f32::NAN), px(9999.0));
        let consumed = st.apply_delta(LogicalPoint::new(px(dx), px(dy)));
        prop_assert_eq!(consumed.x.0, 0.0);
        prop_assert!(st.offset.x.is_finite() && st.offset.y.is_finite());
        let mx = st.max_offset();
        prop_assert!(st.offset.y.0 >= 0.0 && st.offset.y.0 <= mx.y.0 + 1e-4);
        if dy.is_finite() {
            if dy >= 0.0 {
                prop_assert!(consumed.y.0 >= -1e-5 && consumed.y.0 <= dy + 1e-4);
            } else {
                prop_assert!(consumed.y.0 <= 1e-5 && consumed.y.0 >= dy - 1e-4);
            }
        }
        st.content.height = px(0.0);
        st.clamp();
        prop_assert_eq!(st.offset.y.0, 0.0);
    }

    #[test]
    fn prop_virtual_list_state_never_panics_or_inverts(
        count in prop_oneof![0usize..5000usize, Just(usize::MAX / 4)],
        row_h in prop_oneof![0.0f32..200.0f32, Just(-5.0f32), Just(f32::NAN), Just(0.5f32)],
        overscan in prop_oneof![0usize..16usize, Just(usize::MAX)],
        scroll_y in prop_oneof![-100.0f32..1e6f32, Just(f32::NAN), Just(f32::INFINITY)],
        vp_h in prop_oneof![-10.0f32..2000.0f32, Just(f32::NAN), Just(f32::INFINITY)],
    ) {
        let vl = VirtualListState::uniform(count, px(row_h), overscan);
        let r = vl.compute_visible_range(px(scroll_y), px(vp_h));
        prop_assert!(r.start <= r.end && r.end <= count);
        if count > 0 && row_h.is_finite() && row_h > 0.0 && count < 10_000 {
            let idx = (count / 2).min(count - 1);
            let y = px(idx as f32 * row_h + row_h * 0.5);
            prop_assert_eq!(vl.index_at(y), idx);
        }
    }
}

#[test]
fn color_const_math_helpers_runtime_coverage() {
    assert!((pow_u32(black_box(2.0), black_box(0)) - 1.0).abs() < 1e-12);
    assert!((pow_u32(black_box(2.0), black_box(5)) - 32.0).abs() < 1e-12);
    assert!((pow_u32(black_box(3.0), black_box(4)) - 81.0).abs() < 1e-12);
    assert_eq!(nth_root(black_box(0.0), black_box(5)), 0.0);
    assert_eq!(nth_root(black_box(-2.0), black_box(5)), 0.0);
    assert!((nth_root(black_box(32.0), black_box(5)) - 2.0).abs() < 1e-12);
    assert!((nth_root(black_box(1.0 / 4096.0), black_box(12)) - 0.5).abs() < 1e-12);
}

#[test]
fn math_ops_bounds_overflow_and_degenerate_cases() {
    let mut a = px(10.0);
    a += px(5.0);
    assert_eq!(a, px(15.0));
    a -= px(3.0);
    assert_eq!(a, px(12.0));
    assert_eq!(-a, px(-12.0));
    assert_eq!(px(4.0).min(px(9.0)), px(4.0));
    assert_eq!(ScaleFactor::new(2.0).factor(), 2.0);
    assert_eq!(ScaleFactor::default(), ScaleFactor::ONE);

    assert_eq!(
        snap_box_edges(f64::NAN, 0.0, 10.0, 10.0),
        ([0.0; 4], [0; 4])
    );
    assert_eq!(
        snap_box_edges(0.0, 0.0, f64::INFINITY, 10.0),
        ([0.0; 4], [0; 4])
    );

    assert!(LogicalSize::new(px(f32::NAN), px(10.0)).is_empty());
    assert!(LogicalSize::new(px(0.0), px(10.0)).is_empty());
    assert!(LogicalSize::new(px(10.0), px(0.0)).is_empty());
    assert!(!LogicalSize::new(px(10.0), px(10.0)).is_empty());

    assert_eq!(Affine2D::default(), Affine2D::IDENTITY);
    assert_eq!(
        Affine2D::IDENTITY.transform_rect(LogicalRect::ZERO),
        LogicalRect::ZERO
    );
    assert_eq!(
        Affine2D::scale(f32::NAN, 1.0).transform_rect(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(10.0),
            px(10.0)
        )),
        LogicalRect::ZERO
    );
    let big_x = Affine2D::scale(1e30, 1.0).transform_rect(LogicalRect::new(
        px(1e20),
        px(1.0),
        px(10.0),
        px(10.0),
    ));
    assert_eq!(big_x, LogicalRect::ZERO);
    let big_y = Affine2D::scale(1.0, 1e30).transform_rect(LogicalRect::new(
        px(1.0),
        px(1e20),
        px(10.0),
        px(10.0),
    ));
    assert_eq!(big_y, LogicalRect::ZERO);

    assert_eq!(Affine2D::scale(f32::NAN, 1.0).inverse(), None);
    assert_eq!(Affine2D::scale(0.0, 1.0).inverse(), None);

    assert_eq!(normalize_corner_radii([4.0; 4], 0.0, 10.0), [0.0; 4]);
    assert_eq!(normalize_corner_radii([4.0; 4], 10.0, 0.0), [0.0; 4]);
}

#[test]
fn style_nan_clamps_overflow_clip_and_dead_cascade() {
    let vs = VisualStyle::default()
        .with_backdrop_blur(px(f32::NAN))
        .with_opacity(f32::NAN);
    assert_eq!(vs.backdrop_blur, px(0.0));
    assert_eq!(vs.opacity, 1.0);

    let rounded = Clip::Rounded(CornerRadii::all(px(6.0)));
    let ls = LayoutStyle::default().clip(rounded).overflow_hidden();
    assert_eq!(ls.clip, rounded);

    let mut app = App::new();
    let wid = app.create_window(
        "dead-cascade",
        LogicalSize::new(px(200.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    resolve_dirty_subtrees(&mut tree);
    let doomed = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_inherited_patch(
        doomed,
        InheritedPatch {
            cursor: InheritValue::Value(Cursor::Pointer),
            ..Default::default()
        },
    )
    .unwrap();
    tree.remove_subtree(doomed).unwrap();
    let report = resolve_dirty_subtrees(&mut tree);
    assert_eq!(report.visited, 0);
}

#[test]
fn layout_scaling_boundaries_nested_dedup_and_oof_fallback() {
    let mut taffy_s = taffy::Style::<SmolStr>::default();
    taffy_s.padding.left = taffy::LengthPercentage::percent(0.1);
    taffy_s.size.width = taffy::Dimension::fit_content_px(50.0);
    let unscaled = scale_taffy_style(&taffy_s, 1.0);
    assert_eq!(unscaled, taffy_s);
    let scaled = scale_taffy_style(&taffy_s, 2.0);
    assert_eq!(scaled.padding.left, taffy::LengthPercentage::percent(0.1));
    assert_eq!(scaled.size.width, taffy::Dimension::fit_content_px(100.0));

    let mut app = App::new();
    let wid = app.create_window(
        "lay-cov",
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    layout.sync_silent_location(&tree, root, 1.0, 2.0, 1.0);
    layout.shift_descendant_parent_origins(root, 1.0, 2.0);

    let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().column().fill()));

    let pct_box = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .width(px(200.0))
                    .height_percent(0.5)
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let pct_child = tree
        .create_node(
            pct_box,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let pct_w_box = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .width_percent(0.5)
                    .height(px(60.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let pct_w_child = tree
        .create_node(
            pct_w_box,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let outer_b = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(300.0), px(300.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let outer_c1 = tree
        .create_node(
            outer_b,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(50.0), px(20.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let outer_c2 = tree
        .create_node(
            outer_b,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(50.0), px(20.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_b = tree
        .create_node(
            outer_b,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(120.0), px(120.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_c = tree
        .create_node(
            inner_b,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(30.0), px(20.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let mid = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(250.0), px(250.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let oof_b = tree
        .create_node(
            mid,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .relative()
                    .size(px(200.0), px(200.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let oof_inner = tree
        .create_node(
            oof_b,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .display_none()
                    .size(px(50.0), px(50.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let _ = tree
        .create_node(
            oof_inner,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(20.0), px(20.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let vp = LogicalSize::new(px(800.0), px(600.0));
    let mut meas = |_: &DomTree,
                    _: NodeId,
                    _: NodeKind,
                    k: taffy::Size<Option<f32>>,
                    _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
    layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    let rep_clean = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert_eq!(rep_clean.roots_computed, 0);

    let _ = tree.set_layout_style(
        pct_child,
        Rc::new(LayoutStyle::default().size(px(60.0), px(20.0))),
    );
    layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);

    let _ = tree.set_layout_style(
        pct_w_child,
        Rc::new(LayoutStyle::default().size(px(55.0), px(20.0))),
    );
    layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);

    let doomed = tree
        .create_node(
            outer_b,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(25.0), px(25.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    tree.mark_dirty(doomed, DirtyFlags::LAYOUT);
    tree.remove_subtree(doomed).unwrap();
    layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);

    let _ = tree.set_layout_style(
        outer_c1,
        Rc::new(LayoutStyle::default().size(px(70.0), px(20.0))),
    );
    let _ = tree.set_layout_style(
        outer_c2,
        Rc::new(LayoutStyle::default().size(px(70.0), px(20.0))),
    );
    let _ = tree.set_layout_style(
        inner_c,
        Rc::new(LayoutStyle::default().size(px(45.0), px(20.0))),
    );
    let rep_nested = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert_eq!(rep_nested.roots_computed, 1);

    let _ = tree.set_layout_style(
        oof_inner,
        Rc::new(LayoutStyle::default().size(px(50.0), px(50.0))),
    );
    let rep_oof = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert_eq!(rep_oof.roots_computed, 1);
}

#[test]
fn tree_hitboxes_virtual_list_scroll_and_stale_guards() {
    let mut app = App::new();
    let w1 = app.create_window(
        "t1",
        LogicalSize::new(px(200.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let w2 = app.create_window(
        "t2",
        LogicalSize::new(px(200.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(w1);
    let other_tree = DomTree::new(w2);
    let root = tree.root();
    assert_eq!(root.generation(), 1);
    assert_eq!(tree.next_sibling(root), None);
    assert_eq!(tree.node_id_from_index(9999), None);

    let child = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.set_layout_inset_silent(child, LogicalPoint::new(px(5.0), px(6.0)));
    tree.set_layout_inset_silent(child, LogicalPoint::new(px(5.0), px(6.0)));

    let mut scroll = ScrollStore::new();
    scroll.set_scroll(child, ScrollAxes::Vertical);
    scroll.set_scroll(child, ScrollAxes::Both);
    assert_eq!(scroll.get(child).unwrap().axes, ScrollAxes::Both);

    let mut hitboxes = HitboxList::default();
    let clip = hitboxes.push_clip(
        HitboxList::NO_CLIP,
        LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        CornerRadii::ZERO,
        Affine2D::IDENTITY,
        0,
    );
    hitboxes.push(Hitbox {
        node: child,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_transform: Affine2D::IDENTITY,
        corner_radii: CornerRadii::ZERO,
        clip_id: clip,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    assert!(
        hitboxes
            .hit_test(LogicalPoint::new(px(30.0), px(30.0)))
            .is_none()
    );

    hitboxes.clear();
    hitboxes.push(Hitbox {
        node: child,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_transform: Affine2D::scale(0.0, 0.0),
        corner_radii: CornerRadii::ZERO,
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    assert!(
        hitboxes
            .hit_test(LogicalPoint::new(px(10.0), px(10.0)))
            .is_none()
    );

    hitboxes.clear();
    let rot = Affine2D::translate(-25.0, -25.0)
        .then(Affine2D::rotate(std::f32::consts::FRAC_PI_4))
        .then(Affine2D::translate(25.0, 25.0));
    let local = LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0));
    let aabb = rot.transform_rect(local);
    hitboxes.push(Hitbox {
        node: child,
        local_rect: local,
        world_aabb: aabb,
        world_transform: rot,
        corner_radii: CornerRadii::ZERO,
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    assert!(
        hitboxes
            .hit_test(LogicalPoint::new(
                px(aabb.origin.x.0 + 1.0),
                px(aabb.origin.y.0 + 1.0),
            ))
            .is_none()
    );

    hitboxes.clear();
    hitboxes.push(Hitbox {
        node: child,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_transform: Affine2D::IDENTITY,
        corner_radii: CornerRadii::ZERO,
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    assert!(
        hitboxes
            .hit_test(LogicalPoint::new(px(25.0), px(25.0)))
            .is_some()
    );

    hitboxes.clear();
    hitboxes.push(Hitbox {
        node: child,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(50.0), px(50.0)),
        world_transform: Affine2D::IDENTITY,
        corner_radii: CornerRadii::all(px(20.0)),
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        pointer_events: true,
        enabled: true,
        cursor: Cursor::Default,
    });
    assert!(
        hitboxes
            .hit_test(LogicalPoint::new(px(25.0), px(25.0)))
            .is_some()
    );
    assert!(
        hitboxes
            .hit_test(LogicalPoint::new(px(1.0), px(1.0)))
            .is_none()
    );

    assert_eq!(
        tree.set_layout_style(other_tree.root(), LayoutStyle::default_rc()),
        Err(NodeError::WindowMismatch)
    );
    assert_eq!(
        tree.set_visual_style(root, VisualStyle::default_arc()),
        Ok(false)
    );
    assert_eq!(
        tree.set_visual_style(root, Arc::new(VisualStyle::default())),
        Ok(false)
    );
    assert_eq!(
        tree.set_visual_style(
            root,
            Arc::new(VisualStyle::default().with_background(Color::WHITE))
        ),
        Ok(true)
    );

    let vl = VirtualListState::uniform(100, px(20.0), 1);
    let overflow_range = vl.compute_visible_range(px(f32::MAX), px(f32::MAX));
    assert_eq!(overflow_range.end, 100);

    tree.remove_subtree(child).unwrap();
    assert_eq!(tree.node_id_from_index(child.index()), None);
    assert_eq!(tree.next_sibling(child), None);
    assert_eq!(
        tree.create_node(
            child,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        ),
        Err(NodeError::StaleNode)
    );
    assert_eq!(
        tree.create_node(
            other_tree.root(),
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        ),
        Err(NodeError::WindowMismatch)
    );
    tree.set_geometry(child, LayoutGeometry::default());
    assert_eq!(
        tree.set_layout_style(child, LayoutStyle::default_rc()),
        Err(NodeError::StaleNode)
    );
    tree.set_layout_inset_silent(child, LogicalPoint::ZERO);
    assert_eq!(
        tree.set_visual_style(child, VisualStyle::default_arc()),
        Err(NodeError::StaleNode)
    );
    assert_eq!(
        tree.set_inherited_patch(child, InheritedPatch::default()),
        Err(NodeError::StaleNode)
    );
    assert_eq!(
        tree.merge_inherited_patch(child, InheritedPatch::default()),
        Err(NodeError::StaleNode)
    );
    tree.mark_dirty(child, DirtyFlags::PAINT);
    tree.commit_inherited_style(child, InheritedStyle::root_default());
    assert!(tree.cascade_inputs(child).is_none());
}

#[test]
fn reactive_all_types_tx_batches_links_nesting_and_disposal() {
    let mut slab = GenSlab::<u32>::default();
    assert!(slab.get_by_index(0).is_none());
    assert!(slab.get_mut_by_index(0).is_none());
    assert!(slab.remove(0, 1).is_none());
    let (si, sg) = slab.insert(42);
    assert!(slab.remove(si, sg + 1).is_none());
    assert_eq!(slab.remove(si, sg), Some(42));
    assert!(slab.get_by_index(si).is_none());
    assert!(slab.get_mut_by_index(si).is_none());

    let mut app = App::new();
    let wid = app.create_window(
        "rx-cov",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let win = app.window_mut(wid).unwrap();
    let mut rt = ReactiveRuntime::new();

    let sc = rt.create_scope(None);
    let _ = (sc.index(), sc.generation());
    let sb = rt.create_signal(false);
    let su8 = rt.create_signal(1u8);
    let su32 = rt.create_signal(2u32);
    let sus = rt.create_signal(3usize);
    let sopt = rt.create_signal(Some(4usize));
    let sf32 = rt.create_signal(1.5f32);
    let sf64 = rt.create_signal(2.5f64);
    let ssmol = rt.create_signal(SmolStr::new_static("a"));
    let sbox = rt.create_signal(String::from("hello"));
    let _ = (sb.id().index(), sb.id().generation());
    fn call_clone<T: Clone>(v: &T) -> T {
        v.clone()
    }
    let sb_clone = call_clone(&sb);
    assert_eq!(sb, sb_clone);

    assert_eq!(rt.read_untracked(sb).copied(), Some(false));
    assert_eq!(rt.read(su8).copied(), Some(1));
    assert_eq!(rt.read_untracked(su32).copied(), Some(2));
    assert_eq!(rt.read_untracked(sus).copied(), Some(3));
    assert_eq!(rt.read(sopt).copied(), Some(Some(4)));
    assert_eq!(rt.read_untracked(sf32).copied(), Some(1.5));
    assert_eq!(rt.read(sf64).copied(), Some(2.5));
    assert_eq!(rt.read_untracked(ssmol).map(SmolStr::as_str), Some("a"));
    assert!(rt.write(su8, 9));
    assert!(rt.write(sopt, None));
    assert!(rt.write(sf64, 9.5));

    let tx = rt.tx();
    assert!(!tx.has_pending());
    tx.write(sb, true);
    tx.write(su8, 7);
    tx.write(su32, 8);
    tx.write(sus, 9);
    tx.write(sopt, Some(10));
    tx.write(sf32, 3.5);
    tx.write(sf64, 4.5);
    tx.write(ssmol, SmolStr::new_static("b"));
    tx.write(sbox, String::from("world"));
    tx.update(sbox, |v| {
        v.push('!');
        true
    });
    assert!(tx.has_pending());
    assert_eq!(rt.drain_tx(), 10);
    assert!(!tx.has_pending());
    assert_eq!(rt.read_untracked(sbox).map(String::as_str), Some("world!"));

    rt.dispose_scope(sc);
    rt.dispose_scope(sc);
    assert_eq!(rt.scope_parent(sc), None);

    let sc_parent = rt.create_scope(None);
    let sc_eff = rt.create_scope(Some(sc_parent));
    let eff_scoped = rt.create_effect(win, Some(sc_eff), move |rt, _| {
        let _ = rt.read(sb);
    });
    assert!(rt.is_effect_alive(eff_scoped));
    rt.dispose_scope(sc_eff);
    assert!(!rt.is_effect_alive(eff_scoped));
    let eff_dead_scope = rt.create_effect(win, Some(sc_eff), move |rt, _| {
        let _ = rt.read(sb);
    });
    rt.dispose_effect(eff_dead_scope);
    rt.dispose_scope(sc_parent);

    let sc1 = rt.create_scope(None);
    let sc2 = rt.create_scope(None);
    let sc3 = rt.create_scope(None);
    let d1 = rt.create_signal_scoped(1u32, Some(sc1));
    let d2 = rt.create_signal_scoped(2u32, Some(sc2));
    let d3 = rt.create_signal_scoped(3u32, Some(sc3));
    let eff = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(d1);
        let _ = rt.read(d2);
        let _ = rt.read(d3);
    });
    let _ = (eff.index(), eff.generation());
    rt.dispose_scope(sc2);
    rt.dispose_scope(sc1);
    rt.dispose_scope(sc3);
    rt.dispose_effect(eff);
    rt.dispose_effect(eff);

    let sc_cur = rt.create_scope(None);
    let ca = rt.create_signal(0u32);
    let cb = rt.create_signal_scoped(1u32, Some(sc_cur));
    let cur_pass = Rc::new(Cell::new(0u32));
    let cp = Rc::clone(&cur_pass);
    let _ = rt.create_effect(win, None, move |rt, _| {
        let v = rt.read(ca).copied().unwrap_or(0);
        if cp.get() == 0 {
            cp.set(1);
            let _ = rt.read(cb);
        } else if v == 1 {
            rt.dispose_scope(sc_cur);
        }
    });
    rt.write(ca, 1);
    rt.flush(win);

    let s_batch = rt.create_signal(0u32);
    let batch_runs = Rc::new(Cell::new(0u32));
    let br = Rc::clone(&batch_runs);
    let _ = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(s_batch);
        br.set(br.get() + 1);
    });
    rt.batch(|rt| {
        rt.write(s_batch, 1);
        assert_eq!(rt.flush(win), 0);
        assert_eq!(
            rt.batch_flush(win, |rt| {
                rt.write(s_batch, 2);
            }),
            0
        );
    });
    assert_eq!(rt.flush(win), 1);
    assert_eq!(
        rt.batch_flush(win, |rt| {
            rt.write(s_batch, 3);
        }),
        1
    );

    let s_disp = rt.create_signal(0u32);
    let eb = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(s_disp);
    });
    let _ = rt.create_effect(win, None, move |rt, _| {
        if rt.read(s_disp).copied().unwrap_or(0) > 0 {
            rt.dispose_effect(eb);
        }
    });
    rt.write(s_disp, 1);
    assert_eq!(rt.flush(win), 1);

    let s_re = rt.create_signal(0u32);
    let _ = rt.create_effect(win, None, move |rt, w| {
        let v = rt.read(s_re).copied().unwrap_or(0);
        if v == 1 {
            rt.write(s_re, 2);
            rt.flush(w);
        }
    });
    rt.write(s_re, 1);
    rt.flush(win);

    let sc_dead = rt.create_scope(None);
    let s_dead = rt.create_signal_scoped(1u32, Some(sc_dead));
    rt.dispose_scope(sc_dead);
    let self_cell = Rc::new(Cell::new(None));
    let scell = Rc::clone(&self_cell);
    let s_trig = rt.create_signal(0u32);
    let s_other = rt.create_signal(0u32);
    let e_self = rt.create_effect(win, None, move |rt, _| {
        let v = rt.read(s_trig).copied().unwrap_or(0);
        let _ = rt.read(s_dead);
        if v == 1
            && let Some(me) = scell.get()
        {
            rt.dispose_effect(me);
            let _ = rt.read(s_trig);
            let _ = rt.read(s_other);
        }
    });
    self_cell.set(Some(e_self));
    rt.write(s_trig, 1);
    rt.flush(win);

    let ns1 = rt.create_signal(1u32);
    let ns3 = rt.create_signal(3u32);
    let ns4 = rt.create_signal(4u32);
    let _ = rt.create_effect(win, None, move |rt, w| {
        let _ = rt.create_effect(w, None, move |rt, w2| {
            let _ = rt.read(ns3);
            let _ = rt.read(ns1);
            let _ = rt.create_effect(w2, None, move |rt, _| {
                let _ = rt.read(ns1);
            });
            let _ = rt.read(ns1);
            let _ = rt.read(ns4);
        });
    });

    let p1 = rt.create_signal(1u32);
    let p2 = rt.create_signal(2u32);
    let p3 = rt.create_signal(3u32);
    let mode = Rc::new(Cell::new(0u8));
    let m = Rc::clone(&mode);
    let _ = rt.create_effect(win, None, move |rt, _| match m.get() {
        0 => {
            let _ = rt.read(p2);
        }
        1 => {
            let _ = rt.read(p1);
            let _ = rt.read(p2);
        }
        2 => {
            let _ = rt.read(p1);
            let _ = rt.read(p3);
            let _ = rt.read(p2);
        }
        3 => {
            let _ = rt.read(p1);
        }
        _ => {}
    });
    mode.set(1);
    rt.write(p2, 20);
    rt.flush(win);
    mode.set(2);
    rt.write(p2, 21);
    rt.flush(win);
    mode.set(3);
    rt.write(p2, 22);
    rt.flush(win);
    mode.set(4);
    rt.write(p1, 10);
    rt.flush(win);

    let s_sub = rt.create_signal(0u32);
    let u1 = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(s_sub);
    });
    let u2 = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(s_sub);
    });
    let u3 = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(s_sub);
    });
    rt.dispose_effect(u2);
    rt.dispose_effect(u3);
    rt.dispose_effect(u1);
    let _ = rt.create_effect(win, None, move |rt, _| {
        let _ = rt.read(s_sub);
    });
}

#[test]
fn hitbox_list_sync_motion_updates_boxes_and_clips_at_hidpi() {
    let mut app = App::new();
    let wid = app.create_window(
        "sync-motion",
        LogicalSize::new(px(600.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let panel = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let close_btn = tree
        .create_node(
            panel,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let static_node = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let opacity_node = tree
        .create_node(
            root,
            NodeKind::Box,
            LayoutStyle::default_rc(),
            VisualStyle::default_arc(),
        )
        .unwrap();

    for dpr in [1.0f32, 1.5f32] {
        let mut tl = AnimationTimeline::new();
        let curve = TransitionCurve::Timed {
            duration_s: 0.15,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        };
        tl.start_scalar(Some(panel), PropertyKind::ScaleX, 0.9, 1.0, curve, 0.0);
        tl.start_scalar(Some(panel), PropertyKind::ScaleY, 0.9, 1.0, curve, 0.0);
        tl.start_scalar(Some(panel), PropertyKind::TranslateY, 10.0, 0.0, curve, 0.0);
        tl.start_scalar(
            Some(opacity_node),
            PropertyKind::Opacity,
            0.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.30,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );

        let panel_rect = LogicalRect::new(px(100.0), px(50.0), px(400.0), px(200.0));
        let btn_rect = LogicalRect::new(px(470.0), px(54.0), px(24.0), px(24.0));
        let static_rect = LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0));
        let static_tf = Affine2D::translate(5.0, 5.0);

        let mut motion = MotionTable::new();
        let (_, panel_inherit, _) = motion.bind_node_full(
            panel,
            0,
            Vec2::new(300.0 * dpr, 150.0 * dpr),
            dpr,
            tl.node_motion(panel),
            true,
            [100.0 * dpr, 50.0 * dpr, 400.0 * dpr, 200.0 * dpr],
            Affine2D::IDENTITY,
            false,
        );
        let _ = motion.bind_node_with_parent(
            opacity_node,
            0,
            Vec2::ZERO,
            dpr,
            NodeMotionSnapshot {
                opacity: Some(0.0),
                ..NodeMotionSnapshot::IDENTITY
            },
        );

        let init_tf = motion.logical_affine(panel_inherit, dpr);
        let mut hitboxes = HitboxList::default();
        hitboxes.push(Hitbox {
            node: static_node,
            local_rect: static_rect,
            world_aabb: static_tf.transform_rect(static_rect),
            world_transform: static_tf,
            corner_radii: CornerRadii::ZERO,
            clip_id: HitboxList::NO_CLIP,
            motion_id: 0,
            pointer_events: true,
            enabled: true,
            cursor: Cursor::Default,
        });
        let clip_id = hitboxes.push_clip(
            HitboxList::NO_CLIP,
            panel_rect,
            CornerRadii::ZERO,
            init_tf,
            panel_inherit,
        );
        hitboxes.push(Hitbox {
            node: close_btn,
            local_rect: btn_rect,
            world_aabb: init_tf.transform_rect(btn_rect),
            world_transform: init_tf,
            corner_radii: CornerRadii::ZERO,
            clip_id,
            motion_id: panel_inherit,
            pointer_events: true,
            enabled: true,
            cursor: Cursor::Pointer,
        });

        let resting_upper_right = LogicalPoint::new(px(492.0), px(56.0));
        let initial_shifted = LogicalPoint::new(px(460.0), px(74.0));
        assert!(hitboxes.hit_test(resting_upper_right).is_none());
        assert_eq!(
            hitboxes.hit_test(initial_shifted).map(|h| h.node),
            Some(close_btn)
        );

        tl.advance(0.15);
        let refresh = motion.refresh_from_timeline_damage(&tl);
        assert!(refresh.changed && refresh.affine_changed);
        hitboxes.sync_motion(&motion, dpr);

        assert_eq!(
            hitboxes.hit_test(resting_upper_right).map(|h| h.node),
            Some(close_btn)
        );
        assert!(hitboxes.hit_test(initial_shifted).is_none());
        assert_eq!(
            hitboxes
                .hit_test(LogicalPoint::new(px(20.0), px(20.0)))
                .map(|h| h.node),
            Some(static_node)
        );

        tl.advance(0.25);
        let opacity_only = motion.refresh_from_timeline_damage(&tl);
        assert!(opacity_only.changed && !opacity_only.affine_changed);
    }
}

#[test]
fn oof_dirty_does_not_force_full_tree_write_back() {
    let mut app = App::new();
    let wid = app.create_window(
        "oof-isolation",
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().column().fill()));

    let static_panel = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().column().fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    for _ in 0..40 {
        tree.create_node(
            static_panel,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(100.0), px(12.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    }
    let floating = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(120.0), px(80.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let vp = LogicalSize::new(px(800.0), px(600.0));
    let mut meas = |_: &DomTree,
                    _: NodeId,
                    _: NodeKind,
                    k: taffy::Size<Option<f32>>,
                    _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
    let initial = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert!(initial.nodes_snapped >= 42);

    let _ = tree.set_layout_style(
        floating,
        Rc::new(
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(45.0), px(30.0))
                .size(px(160.0), px(90.0)),
        ),
    );
    let report = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert_eq!(report.nodes_snapped, 1);
    assert!(report.cache_hits >= 1);
    let g = tree.geometry(floating).unwrap();
    assert_eq!(g.world_rect.origin.x.value(), 45.0);
    assert_eq!(g.world_rect.size.width.value(), 160.0);
}

#[test]
fn layout_definite_percent_clip_container_acts_as_local_relayout_boundary() {
    let mut app = App::new();
    let wid = app.create_window(
        "percent-boundary",
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().column().fill()));

    let _titlebar = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(36.0))
                    .flex_shrink(0.0),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let workspace = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_size(px(0.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let left_slot = tree
        .create_node(
            workspace,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(0.5)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    for _ in 0..30 {
        tree.create_node(
            left_slot,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(80.0), px(14.0))),
            VisualStyle::default_arc(),
        )
        .unwrap();
    }
    let right_slot = tree
        .create_node(
            workspace,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(0.5)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let split_container = tree
        .create_node(
            right_slot,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .row()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_head = tree
        .create_node(
            split_container,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(0.5)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let inner_tail = tree
        .create_node(
            split_container,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(0.5)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let vp = LogicalSize::new(px(1200.0), px(800.0));
    let mut meas = |_: &DomTree,
                    _: NodeId,
                    _: NodeKind,
                    k: taffy::Size<Option<f32>>,
                    _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
    let initial = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert!(initial.nodes_snapped >= 35);

    let _ = tree.set_layout_style(
        inner_head,
        Rc::new(
            LayoutStyle::default()
                .column()
                .height_percent(1.0)
                .flex_grow(0.75)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0)),
        ),
    );
    let _ = tree.set_layout_style(
        inner_tail,
        Rc::new(
            LayoutStyle::default()
                .column()
                .height_percent(1.0)
                .flex_grow(0.25)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0)),
        ),
    );
    let local = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    assert_eq!(local.roots_computed, 1);
    assert!(local.nodes_snapped <= 3);
    assert!(local.cache_misses <= 4);
    assert!(
        (tree
            .geometry(inner_head)
            .unwrap()
            .world_rect
            .size
            .width
            .value()
            - 450.0)
            .abs()
            <= 1.0
    );
    assert!(
        (tree
            .geometry(inner_tail)
            .unwrap()
            .world_rect
            .size
            .width
            .value()
            - 150.0)
            .abs()
            <= 1.0
    );

    let resized = layout.compute(
        &mut tree,
        &mut scroll,
        LogicalSize::new(px(800.0), px(600.0)),
        ScaleFactor::ONE,
        &mut meas,
    );
    assert!(resized.nodes_snapped >= 5);
    assert!(
        (tree
            .geometry(inner_head)
            .unwrap()
            .world_rect
            .size
            .width
            .value()
            - 300.0)
            .abs()
            <= 1.0
    );
    assert!(
        (tree
            .geometry(inner_tail)
            .unwrap()
            .world_rect
            .size
            .width
            .value()
            - 100.0)
            .abs()
            <= 1.0
    );
}

#[test]
fn layout_mixed_boundary_and_root_dirty_still_invalidates_boundary_ancestors() {
    let mut app = App::new();
    let wid = app.create_window(
        "mixed-boundary-root",
        LogicalSize::new(px(1200.0), px(800.0)),
        ScaleFactor::ONE,
    );
    let mut tree = DomTree::new(wid);
    let root = tree.root();
    let mut scroll = ScrollStore::new();
    let mut layout = LayoutStore::new();
    let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().column().fill()));

    let stage = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().column().fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let layout_root = tree
        .create_node(
            stage,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().column().fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let hidden_park = tree
        .create_node(
            stage,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().display_none()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let boundary = tree
        .create_node(
            layout_root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .row()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let slot = tree
        .create_node(
            boundary,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0)),
            ),
            VisualStyle::default_arc(),
        )
        .unwrap();

    let vp = LogicalSize::new(px(1200.0), px(800.0));
    let mut meas = |_: &DomTree,
                    _: NodeId,
                    _: NodeKind,
                    k: taffy::Size<Option<f32>>,
                    _: taffy::Size<taffy::AvailableSpace>| {
        LogicalSize::new(px(k.width.unwrap_or(0.0)), px(k.height.unwrap_or(0.0)))
    };
    let _ = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);

    let child = tree
        .create_node(
            slot,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    let parked = tree
        .create_node(
            hidden_park,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().fill()),
            VisualStyle::default_arc(),
        )
        .unwrap();
    tree.reparent(parked, child).unwrap();

    let _ = layout.compute(&mut tree, &mut scroll, vp, ScaleFactor::ONE, &mut meas);
    let g = tree.geometry(parked).unwrap();
    assert!((g.world_rect.size.width.value() - 1200.0).abs() <= 1.0);
    assert!((g.world_rect.size.height.value() - 800.0).abs() <= 1.0);
}

#[test]
fn snap_centered_icon_px_preserves_parity_across_all_container_sizes() {
    for cap in 1u32..=128 {
        for d_step in 1u32..=128 {
            let desired = d_step as f32 * 0.5;
            let snapped = snap_centered_icon_px(cap, desired);
            assert!(snapped >= 1 && snapped <= cap);
            assert_eq!(
                (cap - snapped) & 1,
                0,
                "cap={cap} desired={desired} snapped={snapped}"
            );
            let clamped = desired.clamp(1.0, cap as f32);
            assert!(
                (snapped as f32 - clamped).abs() <= 1.5,
                "cap={cap} desired={desired} snapped={snapped}"
            );
        }
    }
}

#[test]
fn centered_icon_margins_zero_error_and_invariant_under_subpixel_offsets() {
    use crate::{
        theme::{ControlSize, Density, Theme, ThemeConfig},
        tree::ImageNodeId,
    };

    let fracs = [0.0f32, 0.1, 0.25, 0.49, 0.5, 0.51, 0.75, 0.99];
    let scales = [1.0f32, 1.25, 1.5, 1.75, 2.0];
    let densities = [Density::Compact, Density::Balanced, Density::Comfortable];

    for density in densities {
        let theme = Theme::from_config(ThemeConfig {
            density,
            ..Default::default()
        });
        let header_h = theme.density.header_height;
        let dim = theme.density.control_height(ControlSize::Xs);
        let default_icon = px((((dim.0 * 0.60) / 2.0).round() * 2.0).clamp(12.0, 18.0));
        let badge_icon = if dim.0 <= 20.5 { px(14.0) } else { px(16.0) };

        for scale in scales {
            let dpr = ScaleFactor::new(scale);
            let mut app = App::new();
            let wid = app.create_window("parity", LogicalSize::new(px(600.0), px(400.0)), dpr);
            let mut tree = DomTree::new(wid);
            let root = tree.root();
            let _ = tree.set_layout_style(root, Rc::new(LayoutStyle::default().fill()));

            for icon_sz in [default_icon, badge_icon] {
                for &fx in &fracs {
                    for &fy in &fracs {
                        let holder = tree
                            .create_node(
                                root,
                                NodeKind::Box,
                                Rc::new(
                                    LayoutStyle::default()
                                        .absolute()
                                        .inset_xy(px(20.0 + fx / scale), px(20.0 + fy / scale))
                                        .row()
                                        .width(px(120.0))
                                        .height(header_h)
                                        .align_center(),
                                ),
                                VisualStyle::default_arc(),
                            )
                            .unwrap();
                        let btn = tree
                            .create_node(
                                holder,
                                NodeKind::Box,
                                Rc::new(
                                    LayoutStyle::default()
                                        .row()
                                        .size(dim, dim)
                                        .align_center()
                                        .justify_center()
                                        .flex_shrink(0.0),
                                ),
                                VisualStyle::default_arc(),
                            )
                            .unwrap();
                        let icon = tree
                            .create_node(
                                btn,
                                NodeKind::Image(ImageNodeId(1)),
                                Rc::new(
                                    LayoutStyle::default()
                                        .size(icon_sz, icon_sz)
                                        .flex_shrink(0.0),
                                ),
                                VisualStyle::default_arc(),
                            )
                            .unwrap();

                        let mut scroll = ScrollStore::new();
                        let mut layout = LayoutStore::new();
                        let mut meas =
                            |_: &DomTree,
                             _: NodeId,
                             _: NodeKind,
                             k: taffy::Size<Option<f32>>,
                             _: taffy::Size<taffy::AvailableSpace>| {
                                LogicalSize::new(
                                    px(k.width.unwrap_or(0.0)),
                                    px(k.height.unwrap_or(0.0)),
                                )
                            };
                        let _ = layout.compute(
                            &mut tree,
                            &mut scroll,
                            LogicalSize::new(px(600.0), px(400.0)),
                            dpr,
                            &mut meas,
                        );

                        let hg = tree.geometry(holder).unwrap().physical_rect;
                        let bg = tree.geometry(btn).unwrap().physical_rect;
                        let ig = tree.geometry(icon).unwrap().physical_rect;
                        let ml = (ig[0] - bg[0]) as i32;
                        let mr = ((bg[0] + bg[2]) - (ig[0] + ig[2])) as i32;
                        let mt = (ig[1] - bg[1]) as i32;
                        let mb = ((bg[1] + bg[3]) - (ig[1] + ig[3])) as i32;
                        let bt = (bg[1] - hg[1]) as i32;
                        let bb = ((hg[1] + hg[3]) - (bg[1] + bg[3])) as i32;
                        assert_eq!(
                            (ml, mt),
                            (mr, mb),
                            "density={density:?} scale={scale} icon={icon_sz:?} f=({fx},{fy}) bg={bg:?} ig={ig:?}"
                        );
                        assert_eq!(ig[2], ig[3]);
                        assert_eq!(
                            bt, bb,
                            "button vertical centering in header failed: density={density:?} scale={scale} hg={hg:?} bg={bg:?}"
                        );
                        tree.remove_subtree(holder).unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn window_reorder_child_updates_geometry_a11y_and_preserves_node_count() {
    use accesskit::NodeId as A11yNodeId;

    use crate::headless::{HeadlessApp, HeadlessBackend};

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "reorder",
            LogicalSize::new(px(400.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    headless.activate_a11y(wid);
    let win = headless.window_mut(wid).unwrap();
    let root = win.root();
    let _ = win.set_layout_style(root, LayoutStyle::default().row().fill());
    let row = win
        .create_box(
            root,
            LayoutStyle::default().row().gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        )
        .unwrap();
    let a = win
        .create_box(
            row,
            LayoutStyle::default().size(px(40.0), px(24.0)),
            VisualStyle::default(),
        )
        .unwrap();
    let b = win
        .create_box(
            row,
            LayoutStyle::default().size(px(60.0), px(24.0)),
            VisualStyle::default(),
        )
        .unwrap();
    let c = win
        .create_box(
            row,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
        )
        .unwrap();
    win.set_a11y_label(a, "A");
    win.set_a11y_label(b, "B");
    win.set_a11y_label(c, "C");
    let baseline_nodes = win.live_node_count();

    let first = headless.step_window(wid, 16.0).unwrap();
    assert!(first.did_layout);
    let _ = headless.take_a11y_update(wid);
    let win = headless.window(wid).unwrap();
    assert_eq!(win.children(row), vec![a, b, c]);
    let ax0 = win.node_geometry(a).unwrap().world_rect.origin.x.0;
    let bx0 = win.node_geometry(b).unwrap().world_rect.origin.x.0;
    let cx0 = win.node_geometry(c).unwrap().world_rect.origin.x.0;
    assert!(ax0 < bx0 && bx0 < cx0);

    let win = headless.window_mut(wid).unwrap();
    assert!(!win.reorder_child(row, b, 1).unwrap());
    let noop = headless.step_window(wid, 16.0).unwrap();
    assert!(!noop.did_layout);
    assert!(!noop.did_paint);

    let win = headless.window_mut(wid).unwrap();
    assert!(win.reorder_child(row, c, 0).unwrap());
    assert_eq!(win.live_node_count(), baseline_nodes);
    assert_eq!(win.children(row), vec![c, a, b]);

    let moved_forward = headless.step_window(wid, 16.0).unwrap();
    assert!(moved_forward.did_layout);
    let a11y_update = headless.take_a11y_update(wid).unwrap();
    let row_a11y_id = A11yNodeId(row.to_bits() + 1);
    let row_node = a11y_update
        .nodes
        .iter()
        .find(|(id, _)| *id == row_a11y_id)
        .map(|(_, n)| n)
        .unwrap();
    assert_eq!(
        row_node.children(),
        &[
            A11yNodeId(c.to_bits() + 1),
            A11yNodeId(a.to_bits() + 1),
            A11yNodeId(b.to_bits() + 1),
        ]
    );
    let win = headless.window(wid).unwrap();
    let ax1 = win.node_geometry(a).unwrap().world_rect.origin.x.0;
    let bx1 = win.node_geometry(b).unwrap().world_rect.origin.x.0;
    let cx1 = win.node_geometry(c).unwrap().world_rect.origin.x.0;
    assert!(cx1 < ax1 && ax1 < bx1);
    assert_eq!(win.live_node_count(), baseline_nodes);

    let win = headless.window_mut(wid).unwrap();
    assert!(win.reorder_child(row, c, 99).unwrap());
    assert_eq!(win.children(row), vec![a, b, c]);
    let moved_back = headless.step_window(wid, 16.0).unwrap();
    assert!(moved_back.did_layout);
    let win = headless.window(wid).unwrap();
    let ax2 = win.node_geometry(a).unwrap().world_rect.origin.x.0;
    let bx2 = win.node_geometry(b).unwrap().world_rect.origin.x.0;
    let cx2 = win.node_geometry(c).unwrap().world_rect.origin.x.0;
    assert_eq!((ax2, bx2, cx2), (ax0, bx0, cx0));
    assert_eq!(win.live_node_count(), baseline_nodes);

    let win = headless.window_mut(wid).unwrap();
    let root = win.root();
    let solo_parent = win
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let solo_child = win
        .create_box(solo_parent, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let dead = win
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    win.remove_node(dead);
    assert!(win.reorder_child(dead, solo_child, 0).is_err());
    assert!(win.reorder_child(solo_parent, dead, 0).is_err());
    assert!(win.reorder_child(root, solo_child, 0).is_err());
    assert!(!win.reorder_child(solo_parent, solo_child, 0).unwrap());
}
