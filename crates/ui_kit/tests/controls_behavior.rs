use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ui_core::{
    event::{ImeEvent, KeyCode, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone},
        input::TextInput,
        markdown::MarkdownView,
        overlay::Dialog,
        select::{Select, SelectOption},
        toggle::{CheckState, Checkbox, Switch},
    },
    kit::{context::UiContext, surface::CanvasRoot},
    theme::Theme,
};

#[test]
fn buttons_checkbox_switch_and_gpu_spring_settle() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "controls-test",
            LogicalSize::new(px(400.0), px(260.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    let enabled_clicks = Arc::new(AtomicUsize::new(0));
    let disabled_clicks = Arc::new(AtomicUsize::new(0));
    let check_toggles = Arc::new(AtomicUsize::new(0));

    let (btn_ok, btn_dis, chk_node, switch_thumb) = {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let c1 = Arc::clone(&enabled_clicks);
        let b1 =
            Button::new("Execute")
                .tone(ButtonTone::Buy)
                .mount_with(&mut ctx, root, move || {
                    c1.fetch_add(1, Ordering::SeqCst);
                });
        let c2 = Arc::clone(&disabled_clicks);
        let b2 = Button::new("Locked")
            .tone(ButtonTone::Default)
            .disabled(true)
            .mount_with(&mut ctx, root, move || {
                c2.fetch_add(1, Ordering::SeqCst);
            });
        let c3 = Arc::clone(&check_toggles);
        let chk = Checkbox::new("Whale Filter", CheckState::Unchecked).mount_with(
            &mut ctx,
            root,
            move || {
                c3.fetch_add(1, Ordering::SeqCst);
            },
        );
        let (_, thumb) = Switch::new(true)
            .label("Live Stream")
            .mount_with(&mut ctx, root, || {});
        (b1, b2, chk, thumb)
    };

    headless.step_window(win, 16.0).expect("initial paint");
    let center_of = |app: &HeadlessApp, node| {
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
    };

    let (bx, by) = center_of(&headless, btn_ok);
    headless.click(win, bx, by);
    let (dx, dy) = center_of(&headless, btn_dis);
    headless.click(win, dx, dy);
    let (cx, cy) = center_of(&headless, chk_node);
    headless.click(win, cx, cy);

    assert_eq!(enabled_clicks.load(Ordering::SeqCst), 1);
    assert_eq!(disabled_clicks.load(Ordering::SeqCst), 0);
    assert_eq!(check_toggles.load(Ordering::SeqCst), 1);

    let mut settled = false;
    for _ in 0..80 {
        let out = headless.step_window(win, 16.0).expect("step");
        if out.idle {
            settled = true;
            break;
        }
    }
    assert!(settled, "switch GPU spring should settle to zero-idle");
    let vis = headless
        .window(win)
        .unwrap()
        .tree
        .visual_style(switch_thumb)
        .expect("thumb visual");
    assert!((vis.transform.translate.x.value() - 14.0).abs() < 0.1);
}

#[test]
fn text_input_ime_select_menu_dialog_and_markdown_a11y() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "overlay-test",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    let input_node = {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );
        let (_, input) = TextInput::new("BTC")
            .placeholder("Search")
            .mount(&mut ctx, root);
        Select::new(
            vec![
                SelectOption::new("btc", "BTC-PERP"),
                SelectOption::new("eth", "ETH-PERP").meta("Spot/Perp"),
                SelectOption::new("sol", "SOL-PERP"),
            ],
            Some(1),
        )
        .mount(&mut ctx, root);

        MarkdownView::new(
            "## Brief\n- **Net Inflow** `+$642M`\n\n| Asset | Delta |\n|---|---|\n| BTC | +2.4% |",
        )
        .mount(&mut ctx, root);

        input
    };

    headless.step_window(win, 16.0).expect("step");
    {
        let w = headless.window_mut(win).expect("window");
        w.interaction.focus.focus(&w.tree, input_node, true);
    }
    headless.inject_input(
        win,
        ui_core::event::InputKind::Ime(ImeEvent::Commit {
            text: "中文".into(),
            replace_range: None,
        }),
    );
    let committed = headless
        .window(win)
        .unwrap()
        .editors
        .get(&input_node)
        .unwrap()
        .text();
    assert!(committed.contains("中文"), "IME commit failed: {committed}");

    let modal_dismissed = Arc::new(AtomicUsize::new(0));
    {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let win_root = ctx.root();
        let md = Arc::clone(&modal_dismissed);
        Dialog::new("Confirm Order")
            .description("Submit 0.25 BTC limit order?")
            .confirm_label("Submit", ButtonTone::Buy)
            .mount_with(
                &mut ctx,
                win_root,
                || {},
                || {},
                Some(Box::new(move |_, _| {
                    md.fetch_add(1, Ordering::SeqCst);
                })),
            );
    }
    headless.step_window(win, 16.0).expect("step modal");
    headless.key_tap(win, KeyCode::Escape, Modifiers::default());
    assert_eq!(modal_dismissed.load(Ordering::SeqCst), 1);

    let a11y_update = {
        let w = headless.window_mut(win).expect("window");
        w.a11y.activate();
        w.a11y
            .build_update(&w.tree, &w.texts, &w.scroll, &w.interaction.focus)
    };
    assert!(a11y_update.expect("a11y").nodes.len() > 8);
}
