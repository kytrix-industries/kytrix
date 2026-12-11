use std::rc::Rc;

use ahash::AHashMap;
use proptest::prelude::*;
use ui_core::{
    app::App,
    error::NodeError,
    layout::LayoutStore,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::{
        Cursor, InheritValue, InheritedPatch, InheritedStyle, LayoutStyle, VisualStyle,
        resolve_dirty_subtrees,
    },
    tree::{DomTree, NodeId, NodeKind, ScrollAxes, ScrollState, ScrollStore, VirtualListState},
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
        3 => (0usize..32, arb_inherit_cursor(), arb_inherit_bool(), arb_inherit_bool(), prop::option::of(any::<u8>()), any::<bool>())
            .prop_map(|(idx, cursor, enabled, visible, fg_r, merge)| TreeOp::SetPatch { idx, cursor, enabled, visible, fg_r, merge }),
        2 => (0usize..32, 0.0f32..120.0f32, 0.0f32..80.0f32).prop_map(|(i, w, h)| TreeOp::SetSize(i, w, h)),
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
                        NodeKind::Text(ui_core::tree::TextNodeId(handles.len() as u32))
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
                                InheritValue::Value(ui_core::color::Color::rgb8(r, 128, 200))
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
                        let _ = tree.set_layout_style(n, Rc::new(LayoutStyle::default().size(px(w), px(h))));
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
        tree.mark_dirty(tree.root(), ui_core::tree::DirtyFlags::LAYOUT);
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
                NodeKind::Text(ui_core::tree::TextNodeId(1)),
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
