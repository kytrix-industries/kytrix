use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use smol_str::SmolStr;
use ui_core::{
    event::{
        ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase,
    },
    headless::{HeadlessApp, HeadlessBackend, compare_snapshots, save_snapshot_png},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    render::RgbaImage,
    style::LayoutStyle,
    tree::{FocusPolicy, NodeId},
};
use ui_kit::prelude::*;

fn center_of(app: &HeadlessApp, win: ui_core::tree::WindowId, node: NodeId) -> (f32, f32) {
    let r = app
        .window(win)
        .unwrap()
        .tree
        .geometry(node)
        .unwrap()
        .world_rect;
    (
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    )
}

fn type_str(app: &mut HeadlessApp, win: ui_core::tree::WindowId, text: &str) {
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some(SmolStr::from(text)),
        },
    );
}

#[test]
fn placeholder_vertical_centering_and_live_clearing_at_125_dpi() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "input-placeholder-125",
            LogicalSize::new(px(420.0), px(120.0)),
            ScaleFactor::new(1.25),
        )
        .expect("window");

    let (container, text_node) = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0))),
        );
        TextInput::new("")
            .placeholder("Type symbol or Chinese IME...")
            .leading_icon(IconName::Search)
            .clearable(true)
            .width(px(280.0))
            .mount(&mut ctx, root)
    };

    app.step_window(win, 16.0).expect("placeholder frame");
    let ph_img = app.readback(win).expect("placeholder readback");
    let text_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(text_node)
        .unwrap()
        .device_rect;
    let bg_u8 = Theme::dark().palette.content.to_srgb_u8();

    let mut sum_y = 0.0f64;
    let mut weight = 0.0f64;
    for y in (text_rect.y0.0 + 1)..(text_rect.y1.0 - 1) {
        for x in (text_rect.x0.0 + 1)..(text_rect.x1.0 - 1) {
            let idx = ((y as u32 * ph_img.width + x as u32) * 4) as usize;
            let diff = ph_img.pixels[idx].abs_diff(bg_u8[0]) as u32
                + ph_img.pixels[idx + 1].abs_diff(bg_u8[1]) as u32
                + ph_img.pixels[idx + 2].abs_diff(bg_u8[2]) as u32;
            if diff > 24 {
                sum_y += y as f64 * diff as f64;
                weight += diff as f64;
            }
        }
    }
    assert!(weight > 0.0, "placeholder glyphs must render visibly");
    let centroid_y = sum_y / weight;
    let box_mid_y = (text_rect.y0.0 + text_rect.y1.0) as f64 * 0.5;
    assert!(
        (centroid_y - box_mid_y).abs() <= 3.0,
        "placeholder centroid {centroid_y:.2} must sit near box midline {box_mid_y:.2} (rect {}..{})",
        text_rect.y0.0,
        text_rect.y1.0
    );

    let (cx, cy) = center_of(&app, win, container);
    app.click(win, cx, cy);
    app.inject_input(
        win,
        InputKind::Ime(ImeEvent::Commit {
            text: "三沙".into(),
            replace_range: None,
        }),
    );
    app.step_window(win, 16.0).expect("after ime commit");
    assert_eq!(app.window(win).unwrap().editors[&text_node].text(), "三沙");
    assert!(!app.window(win).unwrap().editors[&text_node].should_show_placeholder());

    let typed_img = app.readback(win).expect("typed readback");
    let tail_x0 = text_rect.x0.0 + 90;
    let tail_x1 = text_rect.x1.0 - 30;
    let mut residual = 0usize;
    for y in (text_rect.y0.0 + 2)..(text_rect.y1.0 - 2) {
        for x in tail_x0..tail_x1 {
            let idx = ((y as u32 * typed_img.width + x as u32) * 4) as usize;
            let diff = typed_img.pixels[idx].abs_diff(bg_u8[0]) as u32
                + typed_img.pixels[idx + 1].abs_diff(bg_u8[1]) as u32
                + typed_img.pixels[idx + 2].abs_diff(bg_u8[2]) as u32;
            if diff > 16 {
                residual += 1;
            }
        }
    }
    assert_eq!(
        residual, 0,
        "placeholder tail must be completely cleared once text is entered"
    );

    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    app.step_window(win, 16.0).expect("backspaced empty");
    assert!(app.window(win).unwrap().editors[&text_node].should_show_placeholder());
}

#[test]
fn middle_insertion_backspace_delete_selection_clipboard_and_submit() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "input-editing",
            LogicalSize::new(px(420.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let changes: Rc<RefCell<Vec<SmolStr>>> = Rc::new(RefCell::new(Vec::new()));
    let submits: Rc<RefCell<Vec<SmolStr>>> = Rc::new(RefCell::new(Vec::new()));
    let ch_c = Rc::clone(&changes);
    let sb_c = Rc::clone(&submits);

    let text_node = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0))),
        );
        let (_, tn) = TextInput::new("Hi三沙😀end")
            .size(ControlSize::Md)
            .suffix("TXT")
            .a11y_label("symbol")
            .mount_with(
                &mut ctx,
                root,
                move |v| ch_c.borrow_mut().push(v),
                move |v| sb_c.borrow_mut().push(v),
            );
        tn
    };

    app.step_window(win, 16.0).expect("initial unfocused");
    {
        let w = app.window_mut(win).unwrap();
        w.interaction.focus.focus(&w.tree, text_node, false);
        w.editors.get_mut(&text_node).unwrap().move_home(false);
    }
    for _ in 0..3 {
        app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    }
    type_str(&mut app, win, "A");
    assert_eq!(
        app.window(win).unwrap().editors[&text_node].text(),
        "Hi三A沙😀end"
    );

    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editors[&text_node].text(),
        "Hi三沙😀end"
    );

    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::Delete, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editors[&text_node].text(),
        "Hi三沙end"
    );

    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::SHIFT);
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::SHIFT);
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    assert_eq!(app.window(win).unwrap().editors[&text_node].text(), "Hiend");

    app.key_tap(win, KeyCode::KeyA, Modifiers::CTRL);
    app.key_tap(win, KeyCode::KeyC, Modifiers::CTRL);
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    assert_eq!(app.window(win).unwrap().editors[&text_node].text(), "");
    app.key_tap(win, KeyCode::KeyV, Modifiers::CTRL);
    assert_eq!(app.window(win).unwrap().editors[&text_node].text(), "Hiend");

    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(submits.borrow().last().map(SmolStr::as_str), Some("Hiend"));
    assert_eq!(changes.borrow().last().map(SmolStr::as_str), Some("Hiend"));
}

#[test]
fn numeric_input_continuous_typing_filtering_stepping_and_focus_retention() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "numeric-input",
            LogicalSize::new(px(420.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let changes: Rc<RefCell<Vec<SmolStr>>> = Rc::new(RefCell::new(Vec::new()));
    let ch_c = Rc::clone(&changes);
    let (num_node, int_node, ro_node, dis_node, zero_step_node) = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let (_, n1) = NumericInput::new("100.0")
            .label("Limit Price")
            .placeholder("0.00")
            .unit("USDT")
            .size(ControlSize::Sm)
            .width(px(260.0))
            .step(0.5)
            .range(0.0, 200.0)
            .max_length(12)
            .clearable(true)
            .mount_with(&mut ctx, root, move |v| ch_c.borrow_mut().push(v));
        let (_, n2) = NumericInput::new("5")
            .allow_decimal(false)
            .allow_negative(false)
            .step(1.0)
            .range(0.0, 10.0)
            .mount(&mut ctx, root);
        let (_, n3) = NumericInput::new("42")
            .read_only(true)
            .focused(true)
            .invalid(true)
            .mount(&mut ctx, root);
        let (_, n4) = NumericInput::new("99")
            .disabled(true)
            .mount_with(&mut ctx, root, |_| {});
        let (_, n5) = NumericInput::new("10").step(0.0).mount(&mut ctx, root);
        let _ = TextInput::new("focused")
            .focused(true)
            .mount(&mut ctx, root);
        (n1, n2, n3, n4, n5)
    };

    app.step_window(win, 16.0).expect("initial");
    assert_eq!(
        app.window(win)
            .unwrap()
            .tree
            .rare(dis_node)
            .unwrap()
            .focus_policy,
        FocusPolicy::None
    );

    let (nx, ny) = center_of(&app, win, num_node);
    app.click(win, nx, ny);
    app.key_tap(win, KeyCode::KeyA, Modifiers::CTRL);
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());

    for ch in ["1", "2", "a", ".", "5", ".", "0"] {
        type_str(&mut app, win, ch);
        app.step_window(win, 16.0).expect("step digit");
        assert_eq!(
            app.window(win).unwrap().interaction.focus.focused(),
            Some(num_node),
            "NumericInput must retain focus across continuous typing"
        );
    }
    assert_eq!(app.window(win).unwrap().editors[&num_node].text(), "12.50");

    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    app.step_window(win, 16.0).expect("step up");
    assert_eq!(app.window(win).unwrap().editors[&num_node].text(), "13.0");
    app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    app.step_window(win, 16.0).expect("step down");
    assert_eq!(app.window(win).unwrap().editors[&num_node].text(), "12.5");
    assert_eq!(
        app.window(win).unwrap().interaction.focus.focused(),
        Some(num_node)
    );
    assert_eq!(changes.borrow().last().map(SmolStr::as_str), Some("12.5"));

    let (ix, iy) = center_of(&app, win, int_node);
    app.click(win, ix, iy);
    type_str(&mut app, win, "-.3");
    assert_eq!(app.window(win).unwrap().editors[&int_node].text(), "35");
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(app.window(win).unwrap().editors[&int_node].text(), "10");
    app.key_tap(win, KeyCode::KeyX, Modifiers::empty());

    let (rx, ry) = center_of(&app, win, ro_node);
    app.click(win, rx, ry);
    type_str(&mut app, win, "7");
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(app.window(win).unwrap().editors[&ro_node].text(), "42");

    let (zx, zy) = center_of(&app, win, zero_step_node);
    app.click(win, zx, zy);
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editors[&zero_step_node].text(),
        "10"
    );
}

#[test]
fn hover_and_focused_border_priority_and_clear_button_flow() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "focus-clear",
            LogicalSize::new(px(420.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let cleared_events = Arc::new(AtomicUsize::new(0));
    let cl = Arc::clone(&cleared_events);
    let (container, text_node, clear_btn) = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(8.0)),
        );
        let (c, tn) = TextInput::new("")
            .placeholder("Search...")
            .leading_icon(IconName::Search)
            .clearable(true)
            .width(px(260.0))
            .mount_with(
                &mut ctx,
                root,
                move |v| {
                    if v.is_empty() {
                        cl.fetch_add(1, Ordering::SeqCst);
                    }
                },
                |_| {},
            );
        TextInput::new("locked")
            .disabled(true)
            .invalid(true)
            .focused(true)
            .mount_with(&mut ctx, root, |_| {}, |_| {});
        let cb = ctx.window.editors[&tn]
            .clear_button_node()
            .expect("clear btn");
        (c, tn, cb)
    };

    app.step_window(win, 16.0).expect("initial");
    assert_eq!(
        app.window(win)
            .unwrap()
            .tree
            .geometry(clear_btn)
            .unwrap()
            .local_rect
            .size
            .width
            .value(),
        0.0
    );

    let (cx, cy) = center_of(&app, win, container);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(cx), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 200.0).expect("hovered");
    let hover_expected = theme.palette.text_muted.with_opacity(0.48).to_srgb_u8();
    let hover_actual = app
        .window(win)
        .unwrap()
        .timeline
        .node_motion(container)
        .border_color
        .expect("hover border")
        .to_srgb_u8();
    assert!(hover_actual[0].abs_diff(hover_expected[0]) <= 8);

    app.click(win, cx - 120.0, cy);
    app.step_window(win, 200.0).expect("focused while hovered");
    assert_eq!(
        app.window(win).unwrap().interaction.focus.focused(),
        Some(text_node)
    );
    let focus_expected = theme.palette.accent.to_srgb_u8();
    let focus_actual = app
        .window(win)
        .unwrap()
        .timeline
        .node_motion(container)
        .border_color
        .expect("focus border")
        .to_srgb_u8();
    assert!(
        focus_actual[0].abs_diff(focus_expected[0]) <= 8
            && focus_actual[1].abs_diff(focus_expected[1]) <= 8,
        "focused border must beat hovered border while pointer remains inside container"
    );

    type_str(&mut app, win, "BTC");
    app.step_window(win, 16.0).expect("typed BTC");
    let clear_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(clear_btn)
        .unwrap()
        .world_rect;
    assert!(
        (clear_rect.size.width.value() - 16.0).abs() <= 1.0,
        "clear button must appear at 16x16 once text is non-empty"
    );

    let (bx, by) = center_of(&app, win, clear_btn);
    app.click(win, bx, by);
    app.step_window(win, 16.0).expect("clicked clear");
    assert_eq!(app.window(win).unwrap().editors[&text_node].text(), "");
    assert_eq!(
        app.window(win).unwrap().interaction.focus.focused(),
        Some(text_node),
        "clicking clear button must keep focus in the editor"
    );
    assert_eq!(cleared_events.load(Ordering::SeqCst), 1);
    assert_eq!(
        app.window(win)
            .unwrap()
            .tree
            .geometry(clear_btn)
            .unwrap()
            .local_rect
            .size
            .width
            .value(),
        0.0
    );

    type_str(&mut app, win, "ETH");
    assert_eq!(app.window(win).unwrap().editors[&text_node].text(), "ETH");
}

#[test]
fn text_input_max_length_counter_password_and_read_only() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "input-constraints",
            LogicalSize::new(px(420.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let (cap_node, cap_counter, pw_node, ro_node) = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let (_, cap) = TextInput::new("")
            .max_length(4)
            .show_count(true)
            .clearable(true)
            .mount(&mut ctx, root);
        let counter = ctx.window.editors[&cap]
            .counter_text_node()
            .expect("counter");
        let (_, pw) = TextInput::new("secret")
            .password(true)
            .mount(&mut ctx, root);
        let (_, ro) = TextInput::new("immutable")
            .read_only(true)
            .clearable(true)
            .mount(&mut ctx, root);
        (cap, counter, pw, ro)
    };

    app.step_window(win, 16.0).expect("initial");
    assert_eq!(
        app.window(win)
            .unwrap()
            .texts
            .get(cap_counter)
            .unwrap()
            .text
            .as_str(),
        "0/4"
    );
    assert!(
        app.window(win).unwrap().editors[&ro_node]
            .clear_button_node()
            .is_none()
    );

    let (x, y) = center_of(&app, win, cap_node);
    app.click(win, x, y);
    type_str(&mut app, win, "A😀三👨‍👩‍👧‍👦extra");
    app.step_window(win, 16.0).expect("capped");
    assert_eq!(
        app.window(win).unwrap().editors[&cap_node].text(),
        "A😀三👨‍👩‍👧‍👦"
    );
    assert_eq!(
        app.window(win)
            .unwrap()
            .texts
            .get(cap_counter)
            .unwrap()
            .text
            .as_str(),
        "4/4"
    );

    assert_eq!(
        app.window(win)
            .unwrap()
            .texts
            .get(pw_node)
            .unwrap()
            .text
            .as_str(),
        "••••••"
    );
    let (px_x, px_y) = center_of(&app, win, pw_node);
    app.click(win, px_x, px_y);
    app.key_tap(win, KeyCode::KeyA, Modifiers::CTRL);
    app.key_tap(win, KeyCode::KeyC, Modifiers::CTRL);
    assert_eq!(
        app.window_mut(win)
            .unwrap()
            .clipboard_mut()
            .get_text()
            .unwrap(),
        ""
    );

    let (rx, ry) = center_of(&app, win, ro_node);
    app.click(win, rx, ry);
    type_str(&mut app, win, "denied");
    assert_eq!(
        app.window(win).unwrap().editors[&ro_node].text(),
        "immutable"
    );
}

#[test]
fn text_area_multiline_max_lines_max_length_clear_scroll_and_variants() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "text-area",
            LogicalSize::new(px(460.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let changes: Rc<RefCell<Vec<SmolStr>>> = Rc::new(RefCell::new(Vec::new()));
    let ch_c = Rc::clone(&changes);

    let (ta_container, ta_node, ta_clear, ta_counter, dis_node) = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let (c, tn) = TextArea::new("Line 1")
            .placeholder("Execution notes...")
            .rows(2)
            .max_lines(3)
            .max_length(40)
            .show_count(true)
            .clearable(true)
            .width(px(300.0))
            .a11y_label("notes")
            .mount_with(&mut ctx, root, move |v| ch_c.borrow_mut().push(v));
        let clr = ctx.window.editors[&tn].clear_button_node().expect("clear");
        let cnt = ctx.window.editors[&tn]
            .counter_text_node()
            .expect("counter");

        TextArea::new("")
            .rows(2)
            .focused(true)
            .invalid(true)
            .read_only(true)
            .mount(&mut ctx, root);

        TextArea::new("count only")
            .rows(1)
            .max_length(20)
            .show_count(true)
            .mount(&mut ctx, root);

        TextArea::new("clear only")
            .rows(1)
            .clearable(true)
            .mount(&mut ctx, root);

        let (_, dn) = TextArea::new("disabled")
            .disabled(true)
            .mount_with(&mut ctx, root, |_| {});
        (c, tn, clr, cnt, dn)
    };

    app.step_window(win, 16.0).expect("initial");
    assert_eq!(
        app.window(win)
            .unwrap()
            .tree
            .rare(dis_node)
            .unwrap()
            .focus_policy,
        FocusPolicy::None
    );
    assert_eq!(
        app.window(win)
            .unwrap()
            .texts
            .get(ta_counter)
            .unwrap()
            .text
            .as_str(),
        "6/40"
    );

    let (cx, cy) = center_of(&app, win, ta_container);
    app.click(win, cx, cy);
    app.key_tap(win, KeyCode::End, Modifiers::empty());
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    type_str(&mut app, win, "Line 2");
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    type_str(&mut app, win, "Line 3");
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.step_window(win, 16.0).expect("multiline typed");

    let text = app.window(win).unwrap().editors[&ta_node].text();
    assert_eq!(text, "Line 1\nLine 2\nLine 3");
    assert_eq!(
        changes.borrow().last().map(SmolStr::as_str),
        Some("Line 1\nLine 2\nLine 3")
    );

    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(cx), px(cy)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-30.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("scrolled");

    let (bx, by) = center_of(&app, win, ta_clear);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(bx), px(by)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(bx), px(by)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(bx), px(by)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("cleared textarea");
    assert_eq!(app.window(win).unwrap().editors[&ta_node].text(), "");
    assert_eq!(
        app.window(win)
            .unwrap()
            .texts
            .get(ta_counter)
            .unwrap()
            .text
            .as_str(),
        "0/40"
    );
}

fn crop_nearest_zoom(src: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32, scale: u32) -> RgbaImage {
    let cw = w.min(src.width.saturating_sub(x0));
    let ch = h.min(src.height.saturating_sub(y0));
    let out_w = cw * scale;
    let out_h = ch * scale;
    let mut pixels = vec![0u8; (out_w * out_h * 4) as usize];
    for sy in 0..ch {
        for sx in 0..cw {
            let si = (((y0 + sy) * src.width + (x0 + sx)) * 4) as usize;
            let px_rgba = &src.pixels[si..si + 4];
            for dy in 0..scale {
                for dx in 0..scale {
                    let di = (((sy * scale + dy) * out_w + (sx * scale + dx)) * 4) as usize;
                    pixels[di..di + 4].copy_from_slice(px_rgba);
                }
            }
        }
    }
    RgbaImage {
        width: out_w,
        height: out_h,
        pixels,
    }
}

fn render_input_showcase(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "input-showcase-125",
            LogicalSize::new(px(440.0), px(340.0)),
            ScaleFactor::new(1.25),
        )
        .expect("window");

    let (focused_box, focused_node) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let card = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(408.0))
                    .padding(LogicalEdges::all(px(14.0)))
                    .gap(px(0.0), px(10.0)),
            )
            .mount(&mut ctx, root);

        TextInput::new("")
            .placeholder("Type symbol or Chinese IME...")
            .leading_icon(IconName::Search)
            .clearable(true)
            .width(px(376.0))
            .mount(&mut ctx, card);

        let (fb, fn_id) = TextInput::new("")
            .placeholder("Type symbol or Chinese IME...")
            .leading_icon(IconName::Search)
            .clearable(true)
            .width(px(376.0))
            .mount(&mut ctx, card);

        TextInput::new("BTCUSDT")
            .placeholder("Max 12 chars...")
            .max_length(12)
            .show_count(true)
            .clearable(true)
            .width(px(376.0))
            .mount(&mut ctx, card);

        NumericInput::new("64250.50")
            .label("Limit Price")
            .unit("USDT")
            .clearable(true)
            .width(px(220.0))
            .mount(&mut ctx, card);

        TextArea::new("Order note: BTC-PERP\nLimit @ 64,250.50")
            .placeholder("Add trading journal note...")
            .max_lines(4)
            .max_length(120)
            .show_count(true)
            .clearable(true)
            .width(px(376.0))
            .rows(4)
            .mount(&mut ctx, card);

        (fb, fn_id)
    };

    app.step_window(win, 16.0).expect("initial");
    let (fx, fy) = center_of(&app, win, focused_node);
    app.click(win, fx, fy);
    app.inject_input(
        win,
        InputKind::Ime(ImeEvent::Commit {
            text: SmolStr::from("三沙市"),
            replace_range: None,
        }),
    );
    let (bx, by) = center_of(&app, win, focused_box);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(bx), px(by)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 200.0).expect("settled");
    assert_eq!(
        app.window(win).unwrap().editors[&focused_node].text(),
        "三沙市"
    );
    app.readback(win).expect("readback")
}

#[test]
fn input_refactor_wgpu_125_dpi_visual_parity() {
    let cpu = render_input_showcase(HeadlessBackend::CpuReference);
    let gpu = render_input_showcase(HeadlessBackend::WgpuAuto);
    assert_eq!(cpu.width, 550);
    assert_eq!(cpu.height, 425);
    let diff = compare_snapshots(&cpu, &gpu, 12).expect("parity");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(
        ratio < 0.02,
        "CPU vs WGPU mismatch too high: {ratio:.4} ({diff:?})"
    );
    if let Ok(dir) = std::env::var("KYTRIX_DUMP_INPUT_SNAPSHOT") {
        let base = std::path::PathBuf::from(dir);
        save_snapshot_png(&gpu, base.join("input_refactor_125dpi.png")).expect("save full");
        let zoom = crop_nearest_zoom(&gpu, 24, 24, 495, 110, 3);
        save_snapshot_png(&zoom, base.join("input_refactor_125dpi_zoom.png")).expect("save zoom");
    }
}

#[test]
fn numeric_alignment_placeholder_caret_and_textarea_footer_125_dpi() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "numeric-textarea-align-125",
            LogicalSize::new(px(420.0), px(280.0)),
            ScaleFactor::new(1.25),
        )
        .expect("win");

    let (ti_box, num_field, num_node, num_empty_node, ta_node) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(10.0)),
        );
        let (tb, _) = TextInput::new("77844")
            .placeholder("Type...")
            .clearable(true)
            .width(px(280.0))
            .mount(&mut ctx, root);
        let (nw, nn) = NumericInput::new("77844")
            .label("Limit Price (Filled)")
            .placeholder("0.00")
            .unit("USDT")
            .clearable(true)
            .width(px(280.0))
            .mount(&mut ctx, root);
        let nf = ctx.window.tree.last_child(nw).unwrap();
        let (_, nen) = NumericInput::new("")
            .label("Limit Price (Empty Focused)")
            .placeholder("0.00")
            .unit("USDT")
            .clearable(true)
            .width(px(280.0))
            .mount(&mut ctx, root);
        let (_, tan) = TextArea::new("等等等等")
            .rows(3)
            .max_length(160)
            .show_count(true)
            .clearable(true)
            .width(px(380.0))
            .mount(&mut ctx, root);
        (tb, nf, nn, nen, tan)
    };

    app.step_window(win, 16.0).expect("step1");
    let (ex, ey) = center_of(&app, win, num_empty_node);
    app.click(win, ex, ey);
    app.step_window(win, 16.0).expect("focused empty numeric");
    let img = app.readback(win).expect("rb");

    let scan = |x0: u32, y0: u32, x1: u32, y1: u32, thresh: u32| {
        let mut min_x = u32::MAX;
        let mut max_x = 0u32;
        let mut min_y = u32::MAX;
        let mut max_y = 0u32;
        for y in y0.min(img.height)..y1.min(img.height) {
            for x in x0.min(img.width)..x1.min(img.width) {
                let i = ((y * img.width + x) * 4) as usize;
                let s = img.pixels[i] as u32 + img.pixels[i + 1] as u32 + img.pixels[i + 2] as u32;
                if s > thresh {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        (min_x, max_x, min_y, max_y)
    };

    let (ti_r, num_fr, num_nr, num_clr, num_enr, ta_cr, ta_clr) = {
        let w = app.window(win).unwrap();
        let nc = w.editors[&num_node].clear_button_node().unwrap();
        let tc = w.editors[&ta_node].counter_text_node().unwrap();
        let tclr = w.editors[&ta_node].clear_button_node().unwrap();
        (
            w.tree.geometry(ti_box).unwrap().device_rect,
            w.tree.geometry(num_field).unwrap().device_rect,
            w.tree.geometry(num_node).unwrap().device_rect,
            w.tree.geometry(nc).unwrap().device_rect,
            w.tree.geometry(num_empty_node).unwrap().device_rect,
            w.tree.geometry(tc).unwrap().device_rect,
            w.tree.geometry(tclr).unwrap().device_rect,
        )
    };

    let ti_ink = scan(
        (ti_r.x0.0 + 3) as u32,
        (ti_r.y0.0 + 2) as u32,
        (ti_r.x0.0 + 100) as u32,
        (ti_r.y1.0 - 2) as u32,
        300,
    );
    let num_ink = scan(
        (num_nr.x0.0 + 2) as u32,
        (num_nr.y0.0 + 2) as u32,
        num_nr.x1.0 as u32,
        (num_nr.y1.0 - 2) as u32,
        300,
    );
    let num_clr_ink = scan(
        num_clr.x0.0 as u32,
        num_clr.y0.0 as u32,
        num_clr.x1.0 as u32,
        num_clr.y1.0 as u32,
        180,
    );
    let ti_rel_mid = (ti_ink.2 + ti_ink.3) as f32 * 0.5 - ti_r.y0.0 as f32;
    let num_rel_mid = (num_ink.2 + num_ink.3) as f32 * 0.5 - num_fr.y0.0 as f32;
    let clr_rel_mid = (num_clr_ink.2 + num_clr_ink.3) as f32 * 0.5 - num_fr.y0.0 as f32;
    assert!(
        (num_rel_mid - ti_rel_mid).abs() <= 1.0,
        "NumericInput digits mid ({num_rel_mid}) drifted from TextInput ({ti_rel_mid})"
    );
    assert!(
        (num_rel_mid - clr_rel_mid).abs() <= 1.0,
        "NumericInput digits mid ({num_rel_mid}) drifted from clear icon ({clr_rel_mid})"
    );

    let caret_ink = scan(
        num_enr.x0.0 as u32,
        (num_enr.y0.0 + 2) as u32,
        num_enr.x1.0 as u32,
        (num_enr.y1.0 - 2) as u32,
        500,
    );
    let ph_ink = scan(
        num_enr.x0.0 as u32,
        (num_enr.y0.0 + 2) as u32,
        caret_ink.0,
        (num_enr.y1.0 - 2) as u32,
        180,
    );
    assert!(
        ph_ink.1 < caret_ink.0,
        "Right-aligned placeholder ({ph_ink:?}) overlapped caret ({caret_ink:?})"
    );

    let ta_c_ink = scan(
        ta_cr.x0.0 as u32,
        ta_cr.y0.0 as u32,
        ta_cr.x1.0 as u32,
        ta_cr.y1.0 as u32,
        180,
    );
    let ta_clr_ink = scan(
        ta_clr.x0.0 as u32,
        ta_clr.y0.0 as u32,
        ta_clr.x1.0 as u32,
        ta_clr.y1.0 as u32,
        180,
    );
    let ta_c_mid = (ta_c_ink.2 + ta_c_ink.3) as f32 * 0.5;
    let ta_clr_mid = (ta_clr_ink.2 + ta_clr_ink.3) as f32 * 0.5;
    assert!(
        (ta_c_mid - ta_clr_mid).abs() <= 1.0,
        "TextArea counter ({ta_c_mid}) not level with clear icon ({ta_clr_mid})"
    );

    if let Ok(dir) = std::env::var("KYTRIX_DUMP_INPUT_SNAPSHOT") {
        let base = std::path::PathBuf::from(dir);
        save_snapshot_png(&img, base.join("input_align_fix_125dpi.png")).expect("save");
        let zoom = crop_nearest_zoom(&img, 16, 16, 492, 318, 2);
        save_snapshot_png(&zoom, base.join("input_align_fix_125dpi_zoom.png")).expect("save zoom");
    }
}
