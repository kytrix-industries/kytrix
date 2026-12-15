use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ui::{
    controls::{
        button::{Button, ButtonTone},
        input::TextInput,
        markdown::MarkdownView,
        overlay::ConfirmDialog,
        select::{Select, SelectOption},
        toggle::{CheckState, Checkbox, Switch},
    },
    event::{ImeEvent, KeyCode, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn buttons_checkbox_switch_and_gpu_spring_settle() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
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
        let b1 = Button::new("Execute")
            .tone(ButtonTone::Buy)
            .mount_with(&mut ctx, root, move || {
                c1.fetch_add(1, Ordering::SeqCst);
            })
            .root();
        let c2 = Arc::clone(&disabled_clicks);
        let b2 = Button::new("Locked")
            .tone(ButtonTone::Default)
            .disabled(true)
            .mount_with(&mut ctx, root, move || {
                c2.fetch_add(1, Ordering::SeqCst);
            })
            .root();
        let c3 = Arc::clone(&check_toggles);
        let chk = Checkbox::new("Whale Filter", CheckState::Unchecked).mount_with(
            &mut ctx,
            root,
            move || {
                c3.fetch_add(1, Ordering::SeqCst);
            },
        );
        let sw = Switch::new(true)
            .label("Live Stream")
            .mount_with(&mut ctx, root, || {});
        (b1, b2, chk.root(), sw.thumb())
    };

    headless.step_window(win, 16.0).expect("initial paint");
    let center_of = |app: &HeadlessApp, node| {
        let r = app.window(win).unwrap().node_rect(node).unwrap();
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
    let tx = headless
        .window(win)
        .unwrap()
        .node_motion(switch_thumb)
        .translate
        .x;
    assert!((tx - 16.0).abs() < 0.1);
}

#[test]
fn text_input_ime_select_menu_dialog_and_markdown_a11y() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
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
        let input = TextInput::new("BTC")
            .placeholder("Search")
            .mount(&mut ctx, root)
            .text_node();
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
        w.focus_node(input_node, true);
    }
    headless.inject_input(
        win,
        ui::event::InputKind::Ime(ImeEvent::Commit {
            text: "中文".into(),
            replace_range: None,
        }),
    );
    let committed = headless
        .window(win)
        .unwrap()
        .editor_text(input_node)
        .unwrap();
    assert!(committed.contains("中文"), "IME commit failed: {committed}");

    let modal_dismissed = Arc::new(AtomicUsize::new(0));
    {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let md = Arc::clone(&modal_dismissed);
        ConfirmDialog::new("Confirm Order")
            .description("Submit 0.25 BTC limit order?")
            .confirm_label("Submit", ButtonTone::Buy)
            .mount_with(
                &mut ctx,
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
        w.activate_a11y();
        w.build_a11y_update()
    };
    assert!(a11y_update.expect("a11y").nodes.len() > 8);
}

#[test]
fn select_icon_only_trigger_option_icons_tooltip_and_keyboard_sync() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "icon-select-test",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    let selected_idx = Arc::new(AtomicUsize::new(0));
    let selected_cb = Arc::clone(&selected_idx);

    let (trigger, text_select_trigger) = {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(12.0), px(0.0)),
        );
        let icon_trigger = Select::new(
            vec![
                SelectOption::new("candles", "Candles").icon(IconName::ChartCandles),
                SelectOption::new("hollow", "Hollow Candles").icon(IconName::ChartHollowCandles),
                SelectOption::new("bars", "OHLC Bars").icon(IconName::ChartOhlcBars),
                SelectOption::new("line", "Line").icon(IconName::ChartLine),
                SelectOption::new("step", "Step Line").icon(IconName::ChartStepLine),
            ],
            Some(0),
        )
        .fit_content(true)
        .icon_only_trigger(true)
        .tooltip("Chart Style: Candles")
        .mount_with(&mut ctx, root, move |idx| {
            selected_cb.store(idx, Ordering::SeqCst);
        });

        let text_trigger = Select::new(
            vec![
                SelectOption::new("candles", "Candles").icon(IconName::ChartCandles),
                SelectOption::new("hollow", "Hollow Candles").icon(IconName::ChartHollowCandles),
            ],
            Some(0),
        )
        .fit_content(true)
        .mount(&mut ctx, root);

        (icon_trigger.root(), text_trigger.root())
    };

    headless.step_window(win, 16.0).expect("initial step");

    let (icon_rect, text_rect, init_res_id) = {
        let w = headless.window(win).unwrap();
        let ir = w.node_rect(trigger).expect("icon trigger rect");
        let tr = w.node_rect(text_select_trigger).expect("text trigger rect");
        let children = w.children(trigger);
        assert_eq!(
            children.len(),
            2,
            "icon-only trigger must have icon + chevron only"
        );
        assert!(w.text_content(children[0]).is_none());
        let img = w.image_content(children[0]).expect("trigger icon image");
        assert_eq!(w.a11y_value(trigger), Some("Candles"));
        assert_eq!(w.tooltip(trigger), Some("Chart Style: Candles"));
        (ir, tr, img.resource_id)
    };
    assert!(
        icon_rect.size.width.value() < text_rect.size.width.value(),
        "icon-only trigger ({}) must be narrower than labeled trigger ({})",
        icon_rect.size.width.value(),
        text_rect.size.width.value()
    );
    assert_eq!(init_res_id, IconName::ChartCandles.resource_id());

    headless.click(
        win,
        icon_rect.origin.x.value() + icon_rect.size.width.value() * 0.5,
        icon_rect.origin.y.value() + icon_rect.size.height.value() * 0.5,
    );
    headless.step_window(win, 16.0).expect("open popup");
    assert!(headless.window(win).unwrap().has_open_popups());

    headless.key_tap(win, KeyCode::ArrowDown, Modifiers::default());
    headless.step_window(win, 16.0).expect("arrow down");
    assert_eq!(selected_idx.load(Ordering::SeqCst), 0);
    headless.key_tap(win, KeyCode::Enter, Modifiers::default());
    headless.step_window(win, 160.0).expect("enter commit");
    assert_eq!(selected_idx.load(Ordering::SeqCst), 1);
    {
        let w = headless.window(win).unwrap();
        let children = w.children(trigger);
        let img = w.image_content(children[0]).expect("updated trigger icon");
        assert_eq!(img.resource_id, IconName::ChartHollowCandles.resource_id());
        assert_eq!(w.a11y_value(trigger), Some("Hollow Candles"));
    }

    headless.click(
        win,
        icon_rect.origin.x.value() + icon_rect.size.width.value() * 0.5,
        icon_rect.origin.y.value() + icon_rect.size.height.value() * 0.5,
    );
    headless.step_window(win, 16.0).expect("reopen popup");
    headless.key_tap(win, KeyCode::ArrowDown, Modifiers::default());
    headless.key_tap(win, KeyCode::ArrowDown, Modifiers::default());
    headless.key_tap(win, KeyCode::Enter, Modifiers::default());
    headless
        .step_window(win, 160.0)
        .expect("arrow down x2 enter");
    assert_eq!(selected_idx.load(Ordering::SeqCst), 3);
    {
        let w = headless.window(win).unwrap();
        let children = w.children(trigger);
        let img = w.image_content(children[0]).expect("line trigger icon");
        assert_eq!(img.resource_id, IconName::ChartLine.resource_id());
        assert_eq!(w.a11y_value(trigger), Some("Line"));
    }

    headless.click(
        win,
        icon_rect.origin.x.value() + icon_rect.size.width.value() * 0.5,
        icon_rect.origin.y.value() + icon_rect.size.height.value() * 0.5,
    );
    headless.step_window(win, 16.0).expect("reopen popup 2");
    headless.key_tap(win, KeyCode::ArrowUp, Modifiers::default());
    headless.key_tap(win, KeyCode::Enter, Modifiers::default());
    headless.step_window(win, 160.0).expect("arrow up enter");
    assert_eq!(selected_idx.load(Ordering::SeqCst), 2);
    {
        let w = headless.window(win).unwrap();
        let children = w.children(trigger);
        let img = w.image_content(children[0]).expect("bars trigger icon");
        assert_eq!(img.resource_id, IconName::ChartOhlcBars.resource_id());
        assert_eq!(w.a11y_value(trigger), Some("OHLC Bars"));
    }

    headless.click(
        win,
        icon_rect.origin.x.value() + icon_rect.size.width.value() * 0.5,
        icon_rect.origin.y.value() + icon_rect.size.height.value() * 0.5,
    );
    headless.step_window(win, 16.0).expect("reopen for esc");
    headless.key_tap(win, KeyCode::Escape, Modifiers::default());
    headless.step_window(win, 16.0).expect("close popup");
}
