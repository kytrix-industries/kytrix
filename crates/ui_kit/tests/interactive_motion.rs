use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use ui_core::{
    event::{
        ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    tree::{NodeId, ScrollAxes},
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone},
        input::TextInput,
        navigation::ScrollArea,
        overlay::Dialog,
        select::{Select, SelectOption},
    },
    kit::{
        context::UiContext,
        surface::{CanvasRoot, GlassPanel},
    },
    theme::{ControlSize, TextRole, Theme, ThemeConfig},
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

fn center_of(app: &HeadlessApp, win: ui_core::tree::WindowId, node: NodeId) -> LogicalPoint {
    let g = app
        .window(win)
        .expect("win")
        .tree
        .geometry(node)
        .expect("geom");
    LogicalPoint::new(
        px(g.world_rect.origin.x.value() + g.world_rect.size.width.value() * 0.5),
        px(g.world_rect.origin.y.value() + g.world_rect.size.height.value() * 0.5),
    )
}

#[test]
fn button_hover_press_focus_visible_and_reduce_motion_gates() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "button-motion",
            LogicalSize::new(px(420.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let clicks = Rc::new(Cell::new(0u32));
    let clicks_cb = Rc::clone(&clicks);
    let (glass_btn, disabled_btn) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(24.0)))
                .align_center()
                .gap(px(16.0), px(0.0)),
        );
        let default_btn = Button::new("Execute Order")
            .tone(ButtonTone::Default)
            .size(ControlSize::Md)
            .mount_with(&mut ctx, root, move || {
                clicks_cb.set(clicks_cb.get() + 1);
            });
        let c_dis = Rc::clone(&clicks);
        let disabled_btn = Button::new("Locked")
            .tone(ButtonTone::Primary)
            .disabled(true)
            .mount_with(&mut ctx, root, move || {
                c_dis.set(c_dis.get() + 100);
            });
        (default_btn, disabled_btn)
    };

    app.step_window(win, 16.0).expect("rest");
    let img_rest = app.readback(win).expect("rest img");
    let btn_pt = center_of(&app, win, glass_btn);

    app.inject_input(
        win,
        InputKind::PointerMove {
            position: btn_pt,
            modifiers: Modifiers::empty(),
        },
    );
    let mid = app.step_window(win, 55.0).expect("hover mid");
    assert!(
        mid.motion_only_update,
        "Default Button hover must use zero-layout motion_only_update fast path"
    );
    let rim_mid = app
        .window(win)
        .expect("win")
        .timeline
        .node_motion(glass_btn)
        .rim_boost
        .unwrap_or(1.0);
    assert!(
        rim_mid > 1.05,
        "Default Button hover must boost top-weighted control rim, got {rim_mid}"
    );

    app.step_window(win, 80.0).expect("hover settle");
    let img_hover = app.readback(win).expect("hover img");
    assert!(
        mean_abs_diff(&img_rest.pixels, &img_hover.pixels) > 0.05,
        "Hover transition must visually update button pixels"
    );

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: btn_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 80.0).expect("press settle");
    let press_slot = {
        let w = app.window(win).expect("win");
        w.motion.get(w.motion.slot_of(glass_btn))
    };
    assert!(
        (press_slot.affine().m00 - 0.98).abs() < 0.01,
        "Pressed button scale must reach 0.98, got {}",
        press_slot.affine().m00
    );

    app.inject_input(
        win,
        InputKind::PointerUp {
            position: btn_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(clicks.get(), 1);
    assert!(
        !app.window(win)
            .expect("win")
            .interaction
            .focus
            .focus_visible(),
        "Mouse click must not trigger keyboard focus_visible ring"
    );

    let dis_pt = center_of(&app, win, disabled_btn);
    app.click(win, dis_pt.x.value(), dis_pt.y.value());
    assert_eq!(clicks.get(), 1, "Disabled button must block clicks");

    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(4.0), px(4.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 140.0).expect("release");
    let img_idle_no_ring = app.readback(win).expect("no ring");

    app.window_mut(win).expect("win").interaction.focus.blur();
    app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    app.step_window(win, 20.0).expect("tab focus");
    assert!(
        app.window(win)
            .expect("win")
            .interaction
            .focus
            .focus_visible()
    );
    let img_tab_ring = app.readback(win).expect("tab ring");
    assert!(
        mean_abs_diff(&img_idle_no_ring.pixels, &img_tab_ring.pixels) > 0.02,
        "Keyboard Tab focus must render visible 2px focus ring"
    );

    app.window_mut(win)
        .expect("win")
        .timeline
        .set_reduce_motion(true);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: btn_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 1.0).expect("reduce_motion hover");
    assert!(
        !app.window(win).expect("win").timeline.has_active(),
        "reduce_motion must snap hover transition in 0ms"
    );
}

#[test]
fn overlay_enter_mid_opacity_and_exit_pointer_transparent_autoremove() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "overlay-lifecycle",
            LogicalSize::new(px(520.0), px(340.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let theme = Theme::dark();
    let bg_clicks = Rc::new(Cell::new(0u32));
    let bg_cb = Rc::clone(&bg_clicks);
    let (bg_btn, scrim, modal, pid) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, theme.clone());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .align_center()
                .justify_center(),
        );
        let bg_btn = Button::new("Underlying Action")
            .tone(ButtonTone::Primary)
            .mount_with(&mut ctx, root, move || {
                bg_cb.set(bg_cb.get() + 1);
            });
        let win_root = ctx.root();
        let (scrim, _, pid) = Dialog::new("Glass Modal")
            .description("Testing enter and exit frosted lifecycle")
            .mount_with(&mut ctx, win_root, || {}, || {}, None);
        let modal = ctx.window.tree.first_child(scrim).unwrap();
        (bg_btn, scrim, modal, pid)
    };

    app.step_window(win, 0.0).expect("frame 0");
    app.step_window(win, 60.0).expect("enter mid");
    let mid_op = {
        let w = app.window(win).expect("win");
        w.motion.get(w.motion.slot_of(modal)).opacity()
    };
    assert!(
        mid_op > 0.05 && mid_op < 0.99,
        "Dialog enter mid-frame must have intermediate opacity, got {mid_op}"
    );
    app.step_window(win, 120.0).expect("enter done");
    let settled_op = {
        let w = app.window(win).expect("win");
        w.motion.get(w.motion.slot_of(modal)).opacity()
    };
    assert!((settled_op - 1.0).abs() < 0.01);

    {
        let w = app.window_mut(win).expect("win");
        Dialog::dismiss(w, scrim, Some(modal), pid, &theme);
    }
    assert!(app.window(win).expect("win").tree.is_alive(scrim));
    app.step_window(win, 50.0).expect("exit mid");
    assert!(app.window(win).expect("win").tree.is_alive(scrim));

    let bg_pt = center_of(&app, win, bg_btn);
    app.click(win, bg_pt.x.value(), bg_pt.y.value());
    assert_eq!(
        bg_clicks.get(),
        1,
        "Exiting dialog must be pointer-transparent so underlying UI is immediately interactive"
    );

    app.step_window(win, 100.0).expect("exit complete");
    assert!(
        !app.window(win).expect("win").tree.is_alive(scrim),
        "Exiting dialog must be auto-removed once exit animation completes"
    );

    let reduced_theme = Theme::from_config(ThemeConfig {
        reduce_motion: true,
        ..ThemeConfig::default()
    });
    let (r_scrim, r_modal, r_pid) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, reduced_theme.clone());
        let root = ctx.root();
        let (s, _, p) = Dialog::new("Reduced").mount_with(&mut ctx, root, || {}, || {}, None);
        let m = ctx.window.tree.first_child(s).unwrap();
        (s, m, p)
    };
    app.step_window(win, 16.0).expect("dialog mounted");
    assert!(app.window(win).expect("win").tree.is_alive(r_scrim));
    {
        let w = app.window_mut(win).expect("win");
        Dialog::dismiss(w, r_scrim, Some(r_modal), r_pid, &reduced_theme);
    }
    assert!(
        !app.window(win).expect("win").tree.is_alive(r_scrim),
        "Under reduce_motion, overlay dismissal must remove immediately"
    );
}

#[test]
fn text_input_ime_undo_and_scroll_area_interaction() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "controls-interactive",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let text_val = Rc::new(RefCell::new(SmolStr::new_static("")));
    let tv = Rc::clone(&text_val);

    let (text_node, viewport) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(8.0)),
        );

        let (_, text_node) = TextInput::new("")
            .placeholder("Type here")
            .width(px(240.0))
            .mount_with(&mut ctx, root, move |next| *tv.borrow_mut() = next, |_| {});

        let scroll_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(240.0), px(80.0)),
            VisualStyle::default(),
        );
        let (_, viewport) = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, scroll_host);
        for _ in 0..10 {
            ctx.mount_box(
                viewport,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(24.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
        }
        (text_node, viewport)
    };

    app.step_window(win, 16.0).expect("layout");

    let tp = center_of(&app, win, text_node);
    app.click(win, tp.x.value(), tp.y.value());
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyE,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some("ETH".into()),
        },
    );
    app.inject_input(
        win,
        InputKind::Ime(ImeEvent::Commit {
            text: SmolStr::new_static("永续"),
            replace_range: None,
        }),
    );
    assert_eq!(text_val.borrow().as_str(), "ETH永续");
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyZ,
            state: KeyState::Down,
            modifiers: Modifiers::CTRL,
            repeat: false,
            text: None,
        },
    );
    assert_eq!(text_val.borrow().as_str(), "ETH");

    let vp_pt = center_of(&app, win, viewport);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: vp_pt,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("after scroll");
    assert!(app.window(win).unwrap().scroll.offset(viewport).y.value() > 10.0);
}

#[test]
fn select_in_place_exit_no_scale_and_125dpi_wgpu_snapshots() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "select-in-place-125dpi",
            LogicalSize::new(px(720.0), px(420.0)),
            ScaleFactor::new(1.25),
        )
        .expect("wgpu window");

    let picked = Rc::new(RefCell::new(Vec::<usize>::new()));
    let picked_cb = Rc::clone(&picked);

    let (trigger, status_text, scroll_vp, scrolled_trigger) = {
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(12.0)),
        );
        let panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, root);
        let body = ctx.mount_box(
            panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(14.0)))
                .gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );
        let row = ctx.mount_box(
            body,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let trigger = Select::new(
            vec![
                SelectOption::new("binance", "Binance Perp").meta("0.02%"),
                SelectOption::new("okx", "OKX Swap").meta("0.02%"),
                SelectOption::new("hl", "Hyperliquid").meta("0.01%"),
                SelectOption::new("lb", "Longbridge US").meta("Stock"),
            ],
            Some(0),
        )
        .width(px(210.0))
        .mount_with(&mut ctx, row, move |idx| {
            picked_cb.borrow_mut().push(idx);
        });

        Select::new(
            vec![
                SelectOption::new("limit", "Limit").meta("Maker"),
                SelectOption::new("market", "Market").meta("Taker"),
            ],
            None,
        )
        .placeholder("Order Type...")
        .width(px(160.0))
        .mount(&mut ctx, row);

        let status_text = ctx.mount_text(
            body,
            "Selected: Binance Perp",
            TextRole::Meta,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );

        let scroll_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(150.0)),
            VisualStyle::default(),
        );
        let (_, scroll_vp) = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, scroll_host);
        let scroll_inner = ctx.mount_box(
            scroll_vp,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(10.0)),
            VisualStyle::default(),
        );
        ctx.mount_box(
            scroll_inner,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(120.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let scrolled_trigger = Select::new(
            vec![
                SelectOption::new("s1", "Scrolled A"),
                SelectOption::new("s2", "Scrolled B"),
            ],
            Some(0),
        )
        .width(px(180.0))
        .mount(&mut ctx, scroll_inner);
        ctx.mount_box(
            scroll_inner,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(140.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        (trigger, status_text, scroll_vp, scrolled_trigger)
    };

    app.step_window(win, 16.0).expect("initial");

    let trig_pt = center_of(&app, win, trigger);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: trig_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 40.0).expect("pressed step");
    let pressed_motion = app.window(win).unwrap().timeline.node_motion(trigger);
    assert!(
        (pressed_motion.scale.x - 1.0).abs() < 1e-4 && (pressed_motion.scale.y - 1.0).abs() < 1e-4,
        "Select trigger must not apply button press scale, got {:?}",
        pressed_motion.scale
    );

    app.inject_input(
        win,
        InputKind::PointerUp {
            position: trig_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 180.0).expect("open settled");

    let popup_node = app
        .window(win)
        .unwrap()
        .interaction
        .popups
        .entries()
        .last()
        .expect("select popup open")
        .root;
    let open_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(popup_node)
        .unwrap()
        .world_rect;
    let trig_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(trigger)
        .unwrap()
        .world_rect;
    assert!(
        (open_rect.origin.x.value() - trig_rect.origin.x.value()).abs() < 1.0
            && (open_rect.origin.y.value()
                - (trig_rect.origin.y.value() + trig_rect.size.height.value() + 4.0))
                .abs()
                < 1.0,
        "popup must sit flush beneath trigger: popup={open_rect:?}, trig={trig_rect:?}"
    );

    let third_opt = app
        .window(win)
        .unwrap()
        .tree
        .children(popup_node)
        .nth(2)
        .expect("Hyperliquid option");
    let opt_pt = center_of(&app, win, third_opt);
    app.click(win, opt_pt.x.value(), opt_pt.y.value());
    assert_eq!(picked.borrow().as_slice(), &[2]);

    {
        let w = app.window_mut(win).unwrap();
        w.texts.set_plain(status_text, "Selected: Hyperliquid");
        w.tree.mark_dirty(
            status_text,
            ui_core::tree::DirtyFlags::LAYOUT | ui_core::tree::DirtyFlags::PAINT,
        );
        let root = w.tree.root();
        w.tree.mark_dirty(root, ui_core::tree::DirtyFlags::LAYOUT);
        w.mark_scene_dirty();
    }

    app.step_window(win, 75.0).expect("mid-exit step");
    {
        let w = app.window(win).unwrap();
        assert!(w.tree.is_alive(popup_node), "popup must still fade at 75ms");
        let mid_rect = w.tree.geometry(popup_node).unwrap().world_rect;
        assert!(
            (mid_rect.origin.x.value() - open_rect.origin.x.value()).abs() < 0.5
                && (mid_rect.origin.y.value() - open_rect.origin.y.value()).abs() < 0.5,
            "mid-exit popup jumped to {:?} instead of staying at {:?}",
            mid_rect.origin,
            open_rect.origin
        );
        let opacity = w
            .timeline
            .node_motion(popup_node)
            .opacity
            .expect("mid-exit opacity");
        assert!(
            opacity > 0.05 && opacity < 0.95,
            "mid-exit popup should be partially transparent, opacity={opacity}"
        );
        let rare = w.tree.rare(popup_node).unwrap();
        assert!(rare.pointer_transparent);
        assert_eq!(rare.a11y_role, None);
    }

    app.step_window(win, 120.0).expect("exit complete");
    assert!(
        !app.window(win).unwrap().tree.is_alive(popup_node),
        "popup must be removed after exit animation finishes"
    );
    assert!(app.window(win).unwrap().interaction.popups.is_empty());

    let vp_pt = center_of(&app, win, scroll_vp);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: vp_pt,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(90.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("after scroll");

    let scrolled_screen = app.window(win).unwrap().node_screen_rect(scrolled_trigger);
    app.click(
        win,
        scrolled_screen.origin.x.value() + scrolled_screen.size.width.value() * 0.5,
        scrolled_screen.origin.y.value() + scrolled_screen.size.height.value() * 0.5,
    );
    app.step_window(win, 180.0).expect("scrolled select open");
    let scrolled_popup = app
        .window(win)
        .unwrap()
        .interaction
        .popups
        .entries()
        .last()
        .expect("scrolled popup")
        .root;
    let sp_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(scrolled_popup)
        .unwrap()
        .world_rect;
    assert!(
        (sp_rect.origin.x.value() - scrolled_screen.origin.x.value()).abs() < 1.0
            && (sp_rect.origin.y.value()
                - (scrolled_screen.origin.y.value() + scrolled_screen.size.height.value() + 4.0))
                .abs()
                < 1.0,
        "scrolled Select popup must align with scrolled trigger screen rect: popup={sp_rect:?}, trig={scrolled_screen:?}"
    );
}
