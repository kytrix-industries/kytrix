use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use proptest::prelude::*;
use ui_core::{
    a11y::{A11yProjector, to_a11y_id},
    app::FramePacer,
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{EventPhase, PopupKind, PopupPlacement, PopupSide, Propagation, RoutedEvent},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        types::Dispatcher,
        windows::ime::{build_ime_clauses, char_index_to_byte},
    },
    style::{InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::shaper::TextContent,
    tree::{FocusPolicy, NodeKind, ScrollAxes, TextNodeId},
};

fn build_focus_app() -> (
    HeadlessApp,
    ui_core::tree::WindowId,
    Vec<ui_core::tree::NodeId>,
    ui_core::tree::NodeId,
    ui_core::tree::NodeId,
    ui_core::tree::NodeId,
) {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "focus-prop",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (vis_stops, hidden_stop, dis_stop, modal_root) = {
        let w = app.window_mut(win).unwrap();
        let root = w.tree.root();
        let mut mk = |parent, lay: LayoutStyle, fp: FocusPolicy| {
            let n = w
                .tree
                .create_node(
                    parent,
                    NodeKind::Box,
                    Rc::new(lay),
                    VisualStyle::default_arc(),
                )
                .unwrap();
            w.tree.rare_mut(n).unwrap().focus_policy = fp;
            n
        };
        let b1 = mk(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let b2 = mk(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let hidden_p = mk(
            root,
            LayoutStyle::default().display_none(),
            FocusPolicy::None,
        );
        let h_stop = mk(
            hidden_p,
            LayoutStyle::default().size(px(40.0), px(20.0)),
            FocusPolicy::TabStop,
        );
        let d_stop = mk(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let modal = mk(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(120.0), px(40.0))
                .size(px(180.0), px(140.0)),
            FocusPolicy::None,
        );
        let m1 = mk(
            modal,
            LayoutStyle::default().size(px(60.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        let m2 = mk(
            modal,
            LayoutStyle::default().size(px(60.0), px(24.0)),
            FocusPolicy::TabStop,
        );
        w.tree
            .set_inherited_patch(
                d_stop,
                InheritedPatch {
                    enabled: InheritValue::Value(false),
                    ..Default::default()
                },
            )
            .unwrap();
        (vec![b1, b2, m1, m2], h_stop, d_stop, modal)
    };
    app.step_window(win, 16.0).unwrap();
    (app, win, vis_stops, hidden_stop, dis_stop, modal_root)
}

#[test]
fn focus_visibility_cycle_trap_and_self_removal_invariants() {
    let (mut app, win, stops, hidden_stop, dis_stop, modal_root) = build_focus_app();
    {
        let w = app.window_mut(win).unwrap();
        assert!(!w.interaction.focus.focus(&w.tree, hidden_stop, true));
        assert!(!w.interaction.focus.focus(&w.tree, dis_stop, true));
        assert!(w.interaction.focus.focus(&w.tree, stops[0], false));
        assert!(!w.interaction.focus.focus_visible());
    }
    app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    assert!(app.window(win).unwrap().interaction.focus.focus_visible());
    let mut fwd = Vec::new();
    for _ in 0..stops.len() {
        fwd.push(
            app.window(win)
                .unwrap()
                .interaction
                .focus
                .focused()
                .unwrap(),
        );
        app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    }
    assert_eq!(fwd.len(), stops.len());
    for n in &fwd {
        assert_ne!(*n, hidden_stop);
        assert_ne!(*n, dis_stop);
    }
    let mut bwd = Vec::new();
    for _ in 0..stops.len() {
        app.key_tap(win, KeyCode::Tab, Modifiers::SHIFT);
        bwd.push(
            app.window(win)
                .unwrap()
                .interaction
                .focus
                .focused()
                .unwrap(),
        );
    }
    bwd.reverse();
    assert_eq!(fwd, bwd);

    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.set_trap(Some(modal_root));
        assert!(!w.interaction.focus.focus(&w.tree, stops[0], true));
        assert!(w.interaction.focus.focus(&w.tree, stops[2], true));
    }
    for _ in 0..6 {
        app.key_tap(win, KeyCode::Tab, Modifiers::empty());
        let f = app
            .window(win)
            .unwrap()
            .interaction
            .focus
            .focused()
            .unwrap();
        assert!(
            app.window(win)
                .unwrap()
                .tree
                .is_same_or_ancestor(modal_root, f)
        );
    }
    app.window_mut(win).unwrap().remove_node(modal_root);
    assert_eq!(
        app.window(win).unwrap().interaction.focus.active_trap(),
        None
    );
    assert_eq!(app.window(win).unwrap().interaction.focus.focused(), None);

    let clicks = Rc::new(Cell::new(0u32));
    let c1 = Rc::clone(&clicks);
    let target = stops[0];
    app.window_mut(win)
        .unwrap()
        .interaction
        .on_event(target, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                c1.set(c1.get() + 1);
            }
            Propagation::Continue
        });
    let r = app
        .window(win)
        .unwrap()
        .tree
        .geometry(target)
        .unwrap()
        .world_rect;
    let pt = r.center();
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::PointerCancel);
    assert_eq!(clicks.get(), 0);
    assert_eq!(app.window(win).unwrap().interaction.pressed_node, None);
    assert_eq!(app.window(win).unwrap().interaction.pointer_capture, None);

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(win, InputKind::WindowFocusChanged { focused: false });
    assert_eq!(clicks.get(), 0);
    assert_eq!(app.window(win).unwrap().interaction.pressed_node, None);

    let panicked_once = Rc::new(Cell::new(false));
    let pflag = Rc::clone(&panicked_once);
    let after_panic = Rc::new(Cell::new(0u32));
    let ap = Rc::clone(&after_panic);
    let b2 = stops[1];
    app.window_mut(win)
        .unwrap()
        .interaction
        .on_event(b2, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                if !pflag.replace(true) {
                    panic!("simulated handler panic");
                }
                ap.set(ap.get() + 1);
            }
            Propagation::Continue
        });
    let pt2 = app
        .window(win)
        .unwrap()
        .tree
        .geometry(b2)
        .unwrap()
        .world_rect
        .center();
    let _ = catch_unwind(AssertUnwindSafe(|| {
        app.inject_input(
            win,
            InputKind::PointerDown {
                position: pt2,
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
    }));
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: pt2,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(after_panic.get(), 1);

    let self_rem = stops[0];
    app.window_mut(win).unwrap().interaction.on_event(
        self_rem,
        EventPhase::Target,
        move |ev, win| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                win.remove_node(self_rem);
            }
            Propagation::Stop
        },
    );
    app.click(win, pt.x.0, pt.y.0);
    assert!(!app.window(win).unwrap().tree.is_alive(self_rem));
    assert!(!app.window(win).unwrap().interaction.is_hovered(self_rem));
}

#[test]
fn bounded_model_check_popup_stack_modal_protection_bfs() {
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum K {
        Pop,
        ModD,
        ModND,
    }
    let to_kind = |k: K| match k {
        K::Pop => PopupKind::Popover,
        K::ModD => PopupKind::Modal { dismissible: true },
        K::ModND => PopupKind::Modal { dismissible: false },
    };

    let mut visited: HashSet<Vec<K>> = HashSet::new();
    let mut queue: VecDeque<Vec<K>> = VecDeque::new();
    visited.insert(Vec::new());
    queue.push_back(Vec::new());

    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "popup-bfs",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let mut checked_transitions = 0usize;
    while let Some(seq) = queue.pop_front() {
        for action in 0..7u8 {
            let (bg_scroll, owner_btn, popup_nodes) = {
                let w = app.window_mut(win).unwrap();
                let root = w.tree.root();
                let old: Vec<_> = w.tree.children(root).collect();
                for c in old {
                    w.remove_node(c);
                }
                let bg = w
                    .tree
                    .create_node(
                        root,
                        NodeKind::Box,
                        Rc::new(LayoutStyle::default().size(px(400.0), px(300.0))),
                        VisualStyle::default_arc(),
                    )
                    .unwrap();
                w.scroll.set_scroll(bg, ScrollAxes::Vertical);
                w.scroll.set_scroll(bg, ScrollAxes::Vertical);
                let owner = w
                    .tree
                    .create_node(
                        bg,
                        NodeKind::Box,
                        Rc::new(
                            LayoutStyle::default()
                                .absolute()
                                .inset_xy(px(10.0), px(10.0))
                                .size(px(40.0), px(20.0)),
                        ),
                        VisualStyle::default_arc(),
                    )
                    .unwrap();
                let mut pnodes = Vec::new();
                for (i, &k) in seq.iter().enumerate() {
                    let pn = w
                        .tree
                        .create_node(
                            root,
                            NodeKind::Box,
                            Rc::new(
                                LayoutStyle::default()
                                    .absolute()
                                    .inset_xy(px(80.0 + i as f32 * 70.0), px(80.0))
                                    .size(px(50.0), px(50.0)),
                            ),
                            VisualStyle::default_arc(),
                        )
                        .unwrap();
                    if k == K::Pop {
                        w.interaction
                            .popups
                            .open_owned(pn, owner, to_kind(k), None, None);
                    } else {
                        w.interaction.popups.open(pn, to_kind(k), None, None);
                    }
                    pnodes.push(pn);
                }
                (bg, owner, pnodes)
            };
            app.step_window(win, 16.0).unwrap();
            if let Some(st) = app.window_mut(win).unwrap().scroll.get_mut(bg_scroll) {
                st.content.height = px(1000.0);
                st.viewport.height = px(300.0);
            }

            let had_non_dismissible = seq.contains(&K::ModND);
            match action {
                0..=2 if seq.len() < 3 => {
                    let k = [K::Pop, K::ModD, K::ModND][action as usize];
                    let w = app.window_mut(win).unwrap();
                    let root = w.tree.root();
                    let pn = w
                        .tree
                        .create_node(
                            root,
                            NodeKind::Box,
                            LayoutStyle::default_rc(),
                            VisualStyle::default_arc(),
                        )
                        .unwrap();
                    w.interaction.popups.open(pn, to_kind(k), None, None);
                }
                3 => {
                    app.click(win, 380.0, 280.0);
                    if had_non_dismissible {
                        assert!(
                            app.window(win)
                                .unwrap()
                                .interaction
                                .popups
                                .entries()
                                .iter()
                                .any(|e| { e.kind == PopupKind::Modal { dismissible: false } })
                        );
                    }
                }
                4 => {
                    app.click(win, 20.0, 20.0);
                    if had_non_dismissible {
                        assert!(
                            app.window(win)
                                .unwrap()
                                .interaction
                                .popups
                                .entries()
                                .iter()
                                .any(|e| { e.kind == PopupKind::Modal { dismissible: false } })
                        );
                    }
                }
                5 => {
                    app.key_tap(win, KeyCode::Escape, Modifiers::empty());
                    if seq.last() == Some(&K::ModND) {
                        assert_eq!(
                            app.window(win).unwrap().interaction.popups.entries().len(),
                            seq.len()
                        );
                    }
                }
                _ => {
                    let out = app.inject_input(
                        win,
                        InputKind::Scroll {
                            position: LogicalPoint::new(px(380.0), px(280.0)),
                            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(40.0))),
                            phase: ScrollPhase::Update,
                            modifiers: Modifiers::empty(),
                        },
                    );
                    if app
                        .window(win)
                        .unwrap()
                        .interaction
                        .popups
                        .top_modal()
                        .is_some()
                    {
                        assert!(!out.scroll_changed);
                    }
                }
            }
            let _ = (owner_btn, popup_nodes);
            let next_seq: Vec<K> = app
                .window(win)
                .unwrap()
                .interaction
                .popups
                .entries()
                .iter()
                .map(|e| match e.kind {
                    PopupKind::Popover => K::Pop,
                    PopupKind::Modal { dismissible: true } => K::ModD,
                    PopupKind::Modal { dismissible: false } => K::ModND,
                })
                .collect();
            let ids: HashSet<_> = app
                .window(win)
                .unwrap()
                .interaction
                .popups
                .entries()
                .iter()
                .map(|e| e.id)
                .collect();
            assert_eq!(ids.len(), next_seq.len());
            checked_transitions += 1;
            if next_seq.len() <= 3 && visited.insert(next_seq.clone()) {
                queue.push_back(next_seq);
            }
        }
    }
    assert!(visited.len() >= 30 && checked_transitions >= 200);
}

#[test]
fn a11y_structural_axioms_dispatcher_and_pacer_invariants() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "a11y-axioms",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (vis_input, hid_child) = {
        let w = app.window_mut(win).unwrap();
        let root = w.tree.root();
        let inp = w
            .tree
            .create_node(
                root,
                NodeKind::Text(TextNodeId(1)),
                Rc::new(LayoutStyle::default().size(px(120.0), px(24.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.texts.set(inp, TextContent::plain(""));
        {
            let r = w.tree.rare_mut(inp).unwrap();
            r.a11y_role = Some(accesskit::Role::TextInput);
            r.focus_policy = FocusPolicy::TabStop;
        }
        let hid = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                LayoutStyle::default_rc(),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.tree.rare_mut(hid).unwrap().a11y_hidden = true;
        let hc = w
            .tree
            .create_node(
                hid,
                NodeKind::Box,
                LayoutStyle::default_rc(),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.tree.rare_mut(hc).unwrap().focus_policy = FocusPolicy::TabStop;
        (inp, hc)
    };
    app.step_window(win, 16.0).unwrap();

    let mut proj = A11yProjector::new("test");
    {
        let w = app.window(win).unwrap();
        assert!(
            proj.build_update(&w.tree, &w.texts, &w.scroll, &w.interaction.focus)
                .is_none()
        );
    }
    proj.activate();
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, hid_child, true);
        let upd = proj
            .build_update(&w.tree, &w.texts, &w.scroll, &w.interaction.focus)
            .expect("active update");
        let root_id = upd.tree.expect("initial tree info").root;
        let node_map: HashMap<_, _> = upd.nodes.iter().map(|(id, n)| (*id, n)).collect();
        assert!(node_map.contains_key(&upd.focus));
        assert!(node_map.contains_key(&root_id));
        let mut parents: HashMap<accesskit::NodeId, usize> = HashMap::new();
        for (_, n) in &upd.nodes {
            for &cid in n.children() {
                assert!(node_map.contains_key(&cid));
                *parents.entry(cid).or_default() += 1;
            }
        }
        for (&id, &cnt) in &parents {
            assert_ne!(id, root_id);
            assert_eq!(cnt, 1);
        }
        let inp_node = node_map[&to_a11y_id(vis_input)];
        assert!(inp_node.value().is_some());
        assert!(!node_map.contains_key(&to_a11y_id(hid_child)));
    }

    let disp = Dispatcher::new();
    let woke = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(AtomicUsize::new(0));
    let r1 = Arc::clone(&ran);
    disp.post(move || {
        r1.fetch_add(1, Ordering::SeqCst);
    });
    let w1 = Arc::clone(&woke);
    disp.attach_waker(Arc::new(move || {
        w1.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(woke.load(Ordering::SeqCst), 1);
    assert_eq!(disp.run_pending(), 1);
    assert_eq!(ran.load(Ordering::SeqCst), 1);

    let mut pacer = FramePacer::new(f64::NAN);
    assert!(pacer.next_deadline_s(f64::NAN, true).is_none());
    assert!(pacer.next_deadline_s(1.0, true).is_some_and(f64::is_finite));
    pacer.record_rendered(f64::NAN, f64::NAN);
    pacer.record_rendered(1.0, 16.0);
    assert!(pacer.next_deadline_s(1.01, false).is_none());
}

proptest! {
    #[test]
    fn prop_popup_placement_never_panics_and_fits_viewport(
        ax in prop_oneof![-500.0f32..1500.0f32, Just(f32::NAN), Just(f32::INFINITY)],
        ay in prop_oneof![-500.0f32..1500.0f32, Just(f32::NAN)],
        aw in -10.0f32..400.0f32,
        ah in -10.0f32..400.0f32,
        pw in prop_oneof![0.0f32..1200.0f32, Just(f32::NAN)],
        ph in prop_oneof![0.0f32..1200.0f32, Just(f32::NAN)],
        vw in 1.0f32..1000.0f32,
        vh in 1.0f32..1000.0f32,
        margin in -10.0f32..100.0f32,
        offset in -20.0f32..40.0f32,
        side_i in 0usize..4usize,
    ) {
        let side = [PopupSide::Bottom, PopupSide::Top, PopupSide::Right, PopupSide::Left][side_i];
        let p = PopupPlacement {
            anchor: LogicalRect::new(px(ax), px(ay), px(aw), px(ah)),
            side,
            offset,
            margin,
        };
        let orig = p.compute_origin(
            LogicalSize::new(px(pw), px(ph)),
            LogicalSize::new(px(vw), px(vh)),
        );
        prop_assert!(orig.is_finite());
        let m = if margin.is_finite() && margin > 0.0 { margin } else { 0.0 };
        let pw_c = if pw.is_finite() && pw > 0.0 { pw } else { 0.0 };
        let ph_c = if ph.is_finite() && ph > 0.0 { ph } else { 0.0 };
        if pw_c + 2.0 * m <= vw {
            prop_assert!(orig.x.0 >= m - 1e-4 && orig.x.0 + pw_c <= vw - m + 1e-4);
        }
        if ph_c + 2.0 * m <= vh {
            prop_assert!(orig.y.0 >= m - 1e-4 && orig.y.0 + ph_c <= vh - m + 1e-4);
        }
    }

    #[test]
    fn prop_win32_ime_clause_partition_and_char_index_safe(
        text in "[a-z三沙😀]{0,32}",
        attrs in prop::collection::vec(0u8..6u8, 0..48),
        char_off in 0usize..64,
    ) {
        let clauses = build_ime_clauses(&text, &attrs);
        let mut cursor = 0usize;
        for cl in &clauses {
            prop_assert!(cl.range.start < cl.range.end);
            prop_assert_eq!(cl.range.start, cursor);
            prop_assert!(text.is_char_boundary(cl.range.start));
            prop_assert!(text.is_char_boundary(cl.range.end));
            cursor = cl.range.end;
        }
        prop_assert_eq!(cursor, text.len());
        let b = char_index_to_byte(&text, char_off);
        prop_assert!(b <= text.len() && text.is_char_boundary(b));
    }
}
