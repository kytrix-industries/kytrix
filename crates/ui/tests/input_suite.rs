use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;
use ui::{
    controls::input::TextInput,
    event::{ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend, RgbaImage},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{CanvasRoot, GlassPanel},
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{ControlSize, Theme},
    tree::{FocusPolicy, NodeId},
};

fn center_of(app: &HeadlessApp, win: ui::tree::WindowId, node: NodeId) -> (f32, f32) {
    let r = app.window(win).unwrap().node_rect(node).unwrap();
    (
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    )
}

fn type_str(app: &mut HeadlessApp, win: ui::tree::WindowId, text: &str) {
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
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
        let h = TextInput::new("")
            .placeholder("Type symbol or Chinese IME...")
            .leading_icon(IconName::Search)
            .width(px(280.0))
            .mount(&mut ctx, root);
        (h.root(), h.text_node())
    };

    app.step_window(win, 16.0).expect("placeholder frame");
    let ph_img = app.readback(win).expect("placeholder readback");
    let text_rect = app
        .window(win)
        .unwrap()
        .node_geometry(text_node)
        .unwrap()
        .device_rect;
    let bg_u8 = Theme::dark().palette.input_well.to_srgb_u8();

    let mut sum_y = 0.0f64;
    let mut weight = 0.0f64;
    for y in (text_rect[1] + 1)..(text_rect[3] - 1) {
        for x in (text_rect[0] + 1)..(text_rect[2] - 1) {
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
    let box_mid_y = (text_rect[1] + text_rect[3]) as f64 * 0.5;
    assert!(
        (centroid_y - box_mid_y).abs() <= 3.0,
        "placeholder centroid {centroid_y:.2} must sit near box midline {box_mid_y:.2} (rect {}..{})",
        text_rect[1],
        text_rect[3]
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
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("三沙")
    );
    assert!(
        !app.window(win)
            .unwrap()
            .editor(text_node)
            .unwrap()
            .should_show_placeholder()
    );

    let typed_img = app.readback(win).expect("typed readback");
    let tail_x0 = text_rect[0] + 90;
    let tail_x1 = text_rect[2] - 30;
    let mut residual = 0usize;
    for y in (text_rect[1] + 2)..(text_rect[3] - 2) {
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
    assert!(
        app.window(win)
            .unwrap()
            .editor(text_node)
            .unwrap()
            .should_show_placeholder()
    );
}

#[test]
fn middle_insertion_backspace_delete_selection_clipboard_and_submit() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
        TextInput::new("Hi三沙😀end")
            .size(ControlSize::Md)
            .a11y_label("symbol")
            .mount_with(
                &mut ctx,
                root,
                move |v| ch_c.borrow_mut().push(v),
                move |v| sb_c.borrow_mut().push(v),
            )
            .text_node()
    };

    app.step_window(win, 16.0).expect("initial unfocused");
    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(text_node, false);
    }
    app.key_tap(win, KeyCode::Home, Modifiers::empty());
    for _ in 0..3 {
        app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    }
    type_str(&mut app, win, "A");
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("Hi三A沙😀end")
    );

    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("Hi三沙😀end")
    );

    app.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(win, KeyCode::Delete, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("Hi三沙end")
    );

    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::SHIFT);
    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::SHIFT);
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("Hiend")
    );

    let cmd = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    app.key_tap(win, KeyCode::KeyA, cmd);
    app.key_tap(win, KeyCode::KeyC, cmd);
    app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("")
    );
    app.key_tap(win, KeyCode::KeyV, cmd);
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("Hiend")
    );

    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    assert_eq!(submits.borrow().last().map(SmolStr::as_str), Some("Hiend"));
    assert_eq!(changes.borrow().last().map(SmolStr::as_str), Some("Hiend"));
}

#[test]
fn hover_and_focused_border_priority_and_variants() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "focus-priority",
            LogicalSize::new(px(420.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let (container, text_node, dis_node) = {
        let w = app.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(8.0)),
        );
        let h_main = TextInput::default()
            .placeholder("Search...")
            .leading_icon(IconName::Search)
            .width(px(260.0))
            .mount_with(&mut ctx, root, |_| {}, |_| {});
        let (c, tn) = (h_main.root(), h_main.text_node());
        let dn = TextInput::new("locked")
            .disabled(true)
            .invalid(true)
            .focused(true)
            .mount_with(&mut ctx, root, |_| {}, |_| {})
            .text_node();
        let _ = TextInput::new("focused")
            .focused(true)
            .mount(&mut ctx, root);
        (c, tn, dn)
    };

    app.step_window(win, 16.0).expect("initial");
    assert_eq!(
        app.window(win).unwrap().focus_policy(dis_node),
        FocusPolicy::None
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
        .node_motion(container)
        .border_color
        .expect("hover border")
        .to_srgb_u8();
    assert!(hover_actual[0].abs_diff(hover_expected[0]) <= 8);

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(cx - 120.0), px(cy)),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.click(win, cx - 120.0, cy);
    app.step_window(win, 200.0).expect("focused while hovered");
    assert_eq!(app.window(win).unwrap().focused_node(), Some(text_node));
    let focus_expected = theme.palette.accent.to_srgb_u8();
    let focus_actual = app
        .window(win)
        .unwrap()
        .node_motion(container)
        .border_color
        .expect("focus border")
        .to_srgb_u8();
    assert!(
        focus_actual[0].abs_diff(focus_expected[0]) <= 8
            && focus_actual[1].abs_diff(focus_expected[1]) <= 8,
        "focused border must beat hovered border while pointer remains inside container"
    );

    type_str(&mut app, win, "ETH");
    assert_eq!(
        app.window(win).unwrap().editor_text(text_node).as_deref(),
        Some("ETH")
    );
}

fn render_input_showcase(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "input-showcase-125",
            LogicalSize::new(px(440.0), px(220.0)),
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
            .width(px(376.0))
            .mount(&mut ctx, card);

        let fh = TextInput::new("")
            .placeholder("Type symbol or Chinese IME...")
            .leading_icon(IconName::Search)
            .width(px(376.0))
            .mount(&mut ctx, card);
        let (fb, fn_id) = (fh.root(), fh.text_node());

        TextInput::new("BTCUSDT")
            .width(px(376.0))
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
        app.window(win)
            .unwrap()
            .editor_text(focused_node)
            .as_deref(),
        Some("三沙市")
    );
    app.readback(win).expect("readback")
}

#[test]
fn input_refactor_wgpu_125_dpi_visual_parity() {
    let cpu = render_input_showcase(HeadlessBackend::Auto);
    let gpu = render_input_showcase(HeadlessBackend::Auto);
    assert_eq!(cpu.width, 550);
    assert_eq!(cpu.height, 275);
    let diff = cpu.diff(&gpu, 12).expect("parity");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(
        ratio < 0.02,
        "CPU vs WGPU mismatch too high: {ratio:.4} ({diff:?})"
    );
}
