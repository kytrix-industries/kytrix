use std::{cell::RefCell, rc::Rc, sync::Arc};

use ui_core::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::EditorOp,
    color::Color,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    math::{CornerRadii, LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::ImeInputPurpose,
    style::{
        Clip, FocusRingStyle, LayoutStyle, NodeStateStyle, RimLightStyle, StateStyleTarget,
        VisualStyle,
    },
    text::{TextContent, TextEditor, TextStyle, TextWrap},
    tree::{FocusPolicy, NodeKind, TextNodeId},
};

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 255.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    sum as f32 / a.len() as f32
}

#[test]
fn interactive_state_hover_press_focus_ring_and_exit_lifecycle() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win_id = app
        .create_window(
            "state-lifecycle",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (btn, overlay) = {
        let win = app.window_mut(win_id).expect("window");
        win.clear_color = Color::hex(0x090A0C);
        let root = win.tree.root();
        let _ = win
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));

        let rim = RimLightStyle::new(
            Color::srgb(1.0, 1.0, 1.0, 0.45),
            Color::srgb(0.85, 0.90, 1.0, 0.28),
            Color::srgb(1.0, 1.0, 1.0, 0.14),
            Color::srgb(1.0, 1.0, 1.0, 0.05),
            18.0,
        );
        let btn = win
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(40.0), px(40.0))
                        .size(px(120.0), px(36.0))
                        .align_center()
                        .justify_center()
                        .clip(Clip::Rounded(CornerRadii::all(px(4.0)))),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_background(Color::hex(0x181B22))
                        .with_radius(px(4.0))
                        .with_border(px(1.0), rim.bottom_hairline)
                        .with_rim(rim),
                ),
            )
            .expect("btn");
        win.tree.rare_mut(btn).expect("rare").focus_policy = FocusPolicy::TabStop;
        win.set_state_style(
            btn,
            NodeStateStyle::default()
                .with_rest(
                    StateStyleTarget::default()
                        .with_fill(Color::hex(0x181B22))
                        .with_border_color(rim.bottom_hairline)
                        .with_rim_boost(1.0)
                        .with_scale(1.0),
                )
                .with_hover(
                    StateStyleTarget::default()
                        .with_fill(Color::hex(0x283244))
                        .with_border_color(Color::srgb(1.0, 1.0, 1.0, 0.30))
                        .with_rim_boost(1.35)
                        .with_scale(1.0),
                )
                .with_pressed(
                    StateStyleTarget::default()
                        .with_fill(Color::hex(0x11151C))
                        .with_rim_boost(0.80)
                        .with_scale(0.98),
                )
                .with_focus_ring(FocusRingStyle {
                    width: px(2.0),
                    offset: px(2.0),
                    color: Color::hex(0x5DA8FF),
                }),
        );

        let label = win
            .tree
            .create_node(
                btn,
                NodeKind::Text(TextNodeId(1)),
                Arc::new(LayoutStyle::default()),
                VisualStyle::default_arc(),
            )
            .expect("label");
        win.texts.set(
            label,
            TextContent::styled("Trade", TextStyle::default().with_color(Color::WHITE)),
        );

        let overlay = win
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(190.0), px(30.0))
                        .size(px(100.0), px(80.0)),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_backdrop_blur(px(10.0))
                        .with_background(Color::srgb(0.12, 0.14, 0.18, 0.82))
                        .with_radius(px(5.0))
                        .with_rim(rim),
                ),
            )
            .expect("overlay");
        (btn, overlay)
    };

    app.step_window(win_id, 16.0).expect("rest frame");
    let img_rest = app.readback(win_id).expect("rest shot");

    app.inject_input(
        win_id,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(100.0), px(58.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let hover_mid = app.step_window(win_id, 55.0).expect("hover mid");
    assert!(
        hover_mid.motion_only_update,
        "hover on pre-bound state_style node must take zero-layout motion_only_update fast path"
    );
    let slot_mid = {
        let w = app.window(win_id).expect("win");
        w.motion.get(w.motion.slot_of(btn))
    };
    assert!(
        slot_mid.rim_boost() > 1.05,
        "rim_boost should brighten on hover"
    );
    let inherit_slot = {
        let w = app.window(win_id).expect("win");
        w.motion.get(w.motion.inherit_slot_of(btn))
    };
    assert_eq!(
        inherit_slot.params[1], 0.0,
        "child inherit_slot must not inherit parent color_override"
    );

    app.step_window(win_id, 90.0).expect("hover settled");
    let img_hover = app.readback(win_id).expect("hover shot");
    assert!(
        mean_abs_diff(&img_rest.pixels, &img_hover.pixels) > 0.15,
        "hover state must visibly change pixels"
    );

    app.inject_input(
        win_id,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(100.0), px(58.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win_id, 85.0).expect("pressed settled");
    let pressed_slot = {
        let w = app.window(win_id).expect("win");
        w.motion.get(w.motion.slot_of(btn))
    };
    assert!(
        (pressed_slot.affine().m00 - 0.98).abs() < 0.01,
        "pressed scale should reach 0.98, got {}",
        pressed_slot.affine().m00
    );

    app.inject_input(
        win_id,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(100.0), px(58.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win_id,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(5.0), px(5.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win_id, 140.0).expect("after click release");
    let img_after_click = app.readback(win_id).expect("after click");
    assert!(
        !app.window(win_id)
            .expect("win")
            .interaction
            .focus
            .focus_visible(),
        "pointer click must not enable keyboard focus_visible"
    );

    app.window_mut(win_id)
        .expect("win")
        .interaction
        .focus
        .blur();
    app.inject_input(
        win_id,
        InputKind::Key {
            code: KeyCode::Tab,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    app.step_window(win_id, 40.0).expect("tab focus");
    assert!(
        app.window(win_id)
            .expect("win")
            .interaction
            .focus
            .focus_visible()
    );
    let img_tab_focus = app.readback(win_id).expect("tab focus shot");
    assert!(
        mean_abs_diff(&img_after_click.pixels, &img_tab_focus.pixels) > 0.05,
        "keyboard Tab focus must paint crisp outer focus_ring"
    );

    let exit_handle = app.window_mut(win_id).expect("win").timeline.start_scalar(
        Some(overlay),
        PropertyKind::Opacity,
        1.0,
        0.0,
        TransitionCurve::Timed {
            duration_s: 0.110,
            easing: Easing::EaseIn,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    app.window_mut(win_id)
        .expect("win")
        .schedule_exit_removal(overlay, exit_handle);
    assert!(app.window(win_id).expect("win").tree.is_alive(overlay));
    app.step_window(win_id, 60.0).expect("overlay exiting mid");
    assert!(app.window(win_id).expect("win").tree.is_alive(overlay));
    let hit_during_exit = app
        .window(win_id)
        .expect("win")
        .hitboxes
        .hit_test(LogicalPoint::new(px(230.0), px(60.0)));
    assert!(
        hit_during_exit.is_none_or(|h| h.node != overlay),
        "exiting overlay must be pointer transparent"
    );
    app.step_window(win_id, 90.0).expect("overlay exit done");
    assert!(
        !app.window(win_id).expect("win").tree.is_alive(overlay),
        "exiting overlay must auto-remove after completion"
    );
}

#[test]
fn text_editor_caret_selection_mask_and_change_callback() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win_id = app
        .create_window(
            "editor-caret",
            LogicalSize::new(px(300.0), px(100.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let changes: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let c_clone = Rc::clone(&changes);
    let box_node = {
        let win = app.window_mut(win_id).expect("win");
        let root = win.tree.root();
        let _ = win
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));
        let box_node = win
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(220.0), px(32.0))
                        .align_center(),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_background(Color::hex(0x14171E))
                        .with_border(px(1.0), Color::hex(0x334155)),
                ),
            )
            .expect("box");
        win.tree.rare_mut(box_node).expect("rare").focus_policy = FocusPolicy::TabStop;
        let text_node = win
            .tree
            .create_node(
                box_node,
                NodeKind::Text(TextNodeId(7)),
                Arc::new(LayoutStyle::default().width_percent(1.0)),
                VisualStyle::default_arc(),
            )
            .expect("text");
        win.texts.set(
            text_node,
            TextContent::styled("", TextStyle::default().with_color(Color::WHITE)),
        );
        let mut editor = TextEditor::new(false);
        editor.set_target_text_node(Some(text_node));
        editor.set_caret_color(Color::hex(0x5DA8FF));
        editor.set_selection_color(Color::hex(0x5DA8FF).with_opacity(0.35));
        win.editors.insert(box_node, editor);
        win.interaction.on_editor_change(box_node, move |s| {
            c_clone.borrow_mut().push(s.to_owned());
        });
        box_node
    };

    app.step_window(win_id, 16.0).expect("initial");
    let before_focus = app.readback(win_id).expect("unfocused");

    app.click(win_id, 40.0, 36.0);
    app.step_window(win_id, 20.0).expect("focused empty");
    let focused_caret = app.readback(win_id).expect("caret visible");
    assert!(
        mean_abs_diff(&before_focus.pixels, &focused_caret.pixels) > 0.005,
        "focused empty editor must render blinking caret"
    );

    app.inject_input(
        win_id,
        InputKind::Key {
            code: KeyCode::KeyB,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some("BTC".into()),
        },
    );
    app.step_window(win_id, 20.0).expect("typed");
    assert_eq!(changes.borrow().last().map(String::as_str), Some("BTC"));

    app.inject_input(
        win_id,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::CTRL,
            repeat: false,
            text: None,
        },
    );
    app.step_window(win_id, 20.0).expect("select all");
    let sel_img = app.readback(win_id).expect("selected");
    assert!(
        !app.window(win_id).expect("win").editors[&box_node]
            .selection()
            .is_collapsed(),
        "Ctrl+A must select all text"
    );
    assert!(
        mean_abs_diff(&focused_caret.pixels, &sel_img.pixels) > 0.05,
        "selection highlight + glyphs must render visibly"
    );

    app.window_mut(win_id)
        .expect("win")
        .editors
        .get_mut(&box_node)
        .unwrap()
        .set_mask_char(Some('*'));
    app.window_mut(win_id)
        .expect("win")
        .set_editor_text(box_node, "secret");
    app.step_window(win_id, 20.0).expect("masked");
    let w = app.window(win_id).expect("win");
    let text_node = w.editors[&box_node].target_text_node().unwrap();
    assert_eq!(w.texts.get(text_node).unwrap().text.as_str(), "******");
    assert_eq!(w.editors[&box_node].text(), "secret");
}

#[test]
fn gpu_motion_slot_pivot_rotation_scale_and_composition_math() {
    use ui_core::{
        animation::{GpuMotionSlot, NodeMotionSnapshot},
        math::Vec2,
    };

    let pivot = Vec2::new(600.0, 68.0);
    let snap = NodeMotionSnapshot {
        translate: Vec2::new(10.0, -4.0),
        scale: Vec2::new(0.8, 0.8),
        rotate_rad: std::f32::consts::FRAC_PI_2,
        ..NodeMotionSnapshot::default()
    };
    let slot = GpuMotionSlot::from_snapshot_scaled(snap, pivot, 2.0);
    let apply = |s: GpuMotionSlot, x: f32, y: f32| {
        (
            s.affine_row0[0] * x + s.affine_row0[1] * y + s.affine_row0[2],
            s.affine_row1[0] * x + s.affine_row1[1] * y + s.affine_row1[2],
        )
    };

    let (px_out, py_out) = apply(slot, pivot.x, pivot.y);
    assert!((px_out - (pivot.x + 20.0)).abs() < 1e-3);
    assert!((py_out - (pivot.y - 8.0)).abs() < 1e-3);

    let (rx, ry) = apply(slot, pivot.x + 10.0, pivot.y);
    assert!((rx - (pivot.x + 20.0)).abs() < 1e-3);
    assert!((ry - (pivot.y - 8.0 + 8.0)).abs() < 1e-3);

    let aff = slot.affine();
    let [ax, ay] = aff.transform_xy(pivot.x + 10.0, pivot.y);
    assert!((ax - rx).abs() < 1e-3);
    assert!((ay - ry).abs() < 1e-3);

    let parent = GpuMotionSlot::from_snapshot_scaled(
        NodeMotionSnapshot {
            translate: Vec2::new(100.0, 0.0),
            ..NodeMotionSnapshot::default()
        },
        Vec2::ZERO,
        1.0,
    );
    let child = GpuMotionSlot::from_snapshot_scaled(
        NodeMotionSnapshot {
            scale: Vec2::new(0.5, 0.5),
            ..NodeMotionSnapshot::default()
        },
        Vec2::ZERO,
        1.0,
    );
    let composed = child.compose_with_parent(parent);
    let (cx, cy) = apply(composed, 10.0, 0.0);
    assert!((cx - 105.0).abs() < 1e-3);
    assert!(cy.abs() < 1e-3);
}

#[test]
fn state_style_focused_beats_hovered_when_cursor_is_over_input() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win_id = app
        .create_window(
            "focus-over-hover",
            LogicalSize::new(px(300.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let rest_border = Color::hex(0x2A2D36);
    let hover_border = Color::hex(0x64748B);
    let focus_border = Color::hex(0xDDD6C7);

    let (container, text_node) = {
        let win = app.window_mut(win_id).expect("win");
        let root = win.tree.root();
        let _ = win
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));
        let container = win
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(220.0), px(30.0)),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_background(Color::hex(0x14171E))
                        .with_border(px(1.0), rest_border),
                ),
            )
            .expect("container");
        win.set_state_style(
            container,
            NodeStateStyle::default()
                .with_rest(
                    StateStyleTarget::default()
                        .with_fill(Color::hex(0x14171E))
                        .with_border_color(rest_border),
                )
                .with_hover(
                    StateStyleTarget::default()
                        .with_fill(Color::hex(0x191D26))
                        .with_border_color(hover_border),
                )
                .with_focused(
                    StateStyleTarget::default()
                        .with_fill(Color::hex(0x14171E))
                        .with_border_color(focus_border),
                )
                .with_focus_within(true)
                .with_durations(0.01, 0.01),
        );
        let text_node = win
            .tree
            .create_node(
                container,
                NodeKind::Text(TextNodeId(11)),
                Arc::new(LayoutStyle::default().fill()),
                VisualStyle::default_arc(),
            )
            .expect("text");
        win.tree.rare_mut(text_node).expect("rare").focus_policy = FocusPolicy::TabStop;
        win.texts.set(
            text_node,
            TextContent::styled("", TextStyle::default().with_color(Color::WHITE)),
        );
        win.editors.insert(text_node, TextEditor::new(false));
        (container, text_node)
    };

    app.step_window(win_id, 16.0).expect("rest");

    app.inject_input(
        win_id,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(60.0), px(35.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win_id, 30.0).expect("hovered");
    let hover_cur = app
        .window(win_id)
        .expect("win")
        .timeline
        .node_motion(container)
        .border_color
        .expect("hover border")
        .to_srgb_u8();
    let hb = hover_border.to_srgb_u8();
    assert!(hover_cur[0].abs_diff(hb[0]) <= 8);

    app.click(win_id, 60.0, 35.0);
    app.step_window(win_id, 30.0)
        .expect("focused while still hovered");
    assert_eq!(
        app.window(win_id).expect("win").interaction.focus.focused(),
        Some(text_node)
    );
    let focused_while_hovered = app
        .window(win_id)
        .expect("win")
        .timeline
        .node_motion(container)
        .border_color
        .expect("focused border")
        .to_srgb_u8();
    let fb = focus_border.to_srgb_u8();
    assert!(
        focused_while_hovered[0].abs_diff(fb[0]) <= 8
            && focused_while_hovered[1].abs_diff(fb[1]) <= 8,
        "focused border must override hovered border while cursor stays over input"
    );

    app.inject_input(
        win_id,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win_id, 30.0)
        .expect("pointer left while focused");
    let focused_unhovered = app
        .window(win_id)
        .expect("win")
        .timeline
        .node_motion(container)
        .border_color
        .expect("unhovered focused border")
        .to_srgb_u8();
    assert!(focused_unhovered[0].abs_diff(fb[0]) <= 8);
}

#[test]
fn editor_ops_clear_counter_clipboard_first_click_and_ime_snapshot() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win_id = app
        .create_window(
            "editor-ops",
            LogicalSize::new(px(360.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (text_node, clear_btn, counter_node) = {
        let win = app.window_mut(win_id).expect("win");
        let root = win.tree.root();
        let _ = win
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));
        let text_node = win
            .tree
            .create_node(
                root,
                NodeKind::Text(TextNodeId(21)),
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(220.0), px(28.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("text");
        win.tree.rare_mut(text_node).expect("rare").focus_policy = FocusPolicy::TabStop;
        win.texts.set(
            text_node,
            TextContent::styled(
                "abcdef",
                TextStyle::default()
                    .with_size(px(14.0))
                    .with_wrap(TextWrap::NoWrap)
                    .with_color(Color::WHITE),
            ),
        );
        let clear_btn = win
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(244.0), px(26.0))
                        .size(px(16.0), px(16.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("clear");
        let counter_node = win
            .tree
            .create_node(
                root,
                NodeKind::Text(TextNodeId(22)),
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(270.0), px(26.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("counter");
        win.texts.set(
            counter_node,
            TextContent::styled("6/10", TextStyle::default().with_color(Color::WHITE)),
        );
        let mut editor = TextEditor::with_text("abcdef", false);
        editor.set_max_chars(Some(10));
        editor.set_clear_button_node(Some(clear_btn));
        editor.set_counter_text_node(Some(counter_node));
        editor.set_placeholder("empty", Color::hex(0x888888));
        win.editors.insert(text_node, editor);
        (text_node, clear_btn, counter_node)
    };

    app.step_window(win_id, 16.0)
        .expect("initial unfocused frame");

    app.click(win_id, 38.0, 34.0);
    app.step_window(win_id, 16.0)
        .expect("first click hits middle");
    let first_caret = app.window(win_id).expect("win").editors[&text_node]
        .selection()
        .focus;
    assert!(
        first_caret > 0 && first_caret < 6,
        "first click while unfocused must place caret inside text, got {first_caret}"
    );

    let snap = app
        .window(win_id)
        .expect("win")
        .focused_editor_ime_snapshot()
        .expect("ime snapshot");
    assert_eq!(snap.text, "abcdef");
    assert_eq!(snap.purpose, ImeInputPurpose::Text);
    assert!(snap.caret_rect.size.height.value() > 0.0);

    app.inject_input(
        win_id,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::CTRL,
            repeat: false,
            text: None,
        },
    );
    app.inject_input(
        win_id,
        InputKind::Key {
            code: KeyCode::KeyC,
            state: KeyState::Down,
            modifiers: Modifiers::CTRL,
            repeat: false,
            text: None,
        },
    );
    app.step_window(win_id, 16.0).expect("copy");

    app.window_mut(win_id)
        .expect("win")
        .editor_ops()
        .borrow_mut()
        .push(EditorOp::Clear {
            node: text_node,
            refocus: true,
        });
    app.step_window(win_id, 16.0).expect("clear op");
    {
        let w = app.window(win_id).expect("win");
        assert_eq!(w.editors[&text_node].text(), "");
        assert_eq!(w.interaction.focus.focused(), Some(text_node));
        assert_eq!(
            w.tree
                .geometry(clear_btn)
                .unwrap()
                .local_rect
                .size
                .width
                .value(),
            0.0
        );
        assert_eq!(w.texts.get(counter_node).unwrap().text.as_str(), "0/10");
    }

    app.inject_input(
        win_id,
        InputKind::Key {
            code: KeyCode::KeyV,
            state: KeyState::Down,
            modifiers: Modifiers::CTRL,
            repeat: false,
            text: None,
        },
    );
    app.step_window(win_id, 16.0).expect("paste");
    {
        let w = app.window(win_id).expect("win");
        assert_eq!(w.editors[&text_node].text(), "abcdef");
        assert!(
            w.tree
                .geometry(clear_btn)
                .unwrap()
                .local_rect
                .size
                .width
                .value()
                > 0.0
        );
        assert_eq!(w.texts.get(counter_node).unwrap().text.as_str(), "6/10");
    }

    app.window_mut(win_id)
        .expect("win")
        .editor_ops()
        .borrow_mut()
        .push(EditorOp::SetText {
            node: text_node,
            text: "1234".into(),
            emit_change: true,
        });
    app.step_window(win_id, 16.0).expect("set text op");
    assert_eq!(
        app.window(win_id).expect("win").editors[&text_node].text(),
        "1234"
    );
}
