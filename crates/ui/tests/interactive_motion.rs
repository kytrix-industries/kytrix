use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use ui::{
    controls::{
        button::{Button, ButtonTone},
        input::TextInput,
        navigation::ScrollArea,
        overlay::{ConfirmDialog, ModalPreset, ModalShell},
        select::{Select, SelectOption},
    },
    event::{
        ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase,
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        surface::{CanvasRoot, GlassPanel},
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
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

fn center_of(app: &HeadlessApp, win: ui::tree::WindowId, node: NodeId) -> LogicalPoint {
    let g = app
        .window(win)
        .expect("win")
        .node_geometry(node)
        .expect("geom");
    LogicalPoint::new(
        px(g.world_rect.origin.x.value() + g.world_rect.size.width.value() * 0.5),
        px(g.world_rect.origin.y.value() + g.world_rect.size.height.value() * 0.5),
    )
}

#[test]
fn button_hover_press_focus_visible_and_reduce_motion_gates() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
            })
            .root();
        let c_dis = Rc::clone(&clicks);
        let disabled_btn = Button::new("Locked")
            .tone(ButtonTone::Primary)
            .disabled(true)
            .mount_with(&mut ctx, root, move || {
                c_dis.set(c_dis.get() + 100);
            })
            .root();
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
    let fill_mid = app.window(win).expect("win").node_motion(glass_btn).fill;
    assert!(
        fill_mid.is_some(),
        "Default Button hover must animate fill color via motion slot"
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
    let press_slot = app.window(win).expect("win").gpu_motion_slot(glass_btn);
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
        !app.window(win).expect("win").focus_visible(),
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

    app.window_mut(win).expect("win").blur_focus();
    app.key_tap(win, KeyCode::Tab, Modifiers::empty());
    app.step_window(win, 20.0).expect("tab focus");
    assert!(app.window(win).expect("win").focus_visible());
    let img_tab_ring = app.readback(win).expect("tab ring");
    assert!(
        mean_abs_diff(&img_idle_no_ring.pixels, &img_tab_ring.pixels) > 0.02,
        "Keyboard Tab focus must render visible 2px focus ring"
    );

    app.window_mut(win).expect("win").set_reduce_motion(true);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: btn_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 1.0).expect("reduce_motion hover");
    assert!(
        !app.window(win).expect("win").has_active_animations(),
        "reduce_motion must snap hover transition in 0ms"
    );
}

#[test]
fn overlay_enter_mid_opacity_and_exit_pointer_transparent_autoremove() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
    let (bg_btn, modal_h) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, theme);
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
            })
            .root();
        let modal_h = ConfirmDialog::new("Glass Modal")
            .description("Testing enter and exit frosted lifecycle")
            .mount_with(&mut ctx, || {}, || {}, None);
        (bg_btn, modal_h)
    };
    let (scrim, modal) = (modal_h.scrim(), modal_h.panel());

    app.step_window(win, 0.0).expect("frame 0");
    app.step_window(win, 60.0).expect("enter mid");
    let mid_op = app
        .window(win)
        .expect("win")
        .gpu_motion_slot(modal)
        .opacity();
    assert!(
        mid_op > 0.05 && mid_op < 0.99,
        "Dialog enter mid-frame must have intermediate opacity, got {mid_op}"
    );
    app.step_window(win, 120.0).expect("enter done");
    let settled_op = app
        .window(win)
        .expect("win")
        .gpu_motion_slot(modal)
        .opacity();
    assert!((settled_op - 1.0).abs() < 0.01);

    {
        let w = app.window_mut(win).expect("win");
        modal_h.dismiss(w);
    }
    assert!(app.window(win).expect("win").is_alive(scrim));
    app.step_window(win, 50.0).expect("exit mid");
    assert!(app.window(win).expect("win").is_alive(scrim));

    let bg_pt = center_of(&app, win, bg_btn);
    app.click(win, bg_pt.x.value(), bg_pt.y.value());
    assert_eq!(
        bg_clicks.get(),
        1,
        "Exiting dialog must be pointer-transparent so underlying UI is immediately interactive"
    );

    app.step_window(win, 100.0).expect("exit complete");
    assert!(
        !app.window(win).expect("win").is_alive(scrim),
        "Exiting dialog must be auto-removed once exit animation completes"
    );

    let reduced_theme = Theme::from_config(ThemeConfig {
        reduce_motion: true,
        ..ThemeConfig::default()
    });
    let r_modal = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, reduced_theme);
        ConfirmDialog::new("Reduced").mount_with(&mut ctx, || {}, || {}, None)
    };
    let r_scrim = r_modal.scrim();
    app.step_window(win, 16.0).expect("dialog mounted");
    assert!(app.window(win).expect("win").is_alive(r_scrim));
    {
        let w = app.window_mut(win).expect("win");
        r_modal.dismiss(w);
    }
    assert!(
        !app.window(win).expect("win").is_alive(r_scrim),
        "Under reduce_motion, overlay dismissal must remove immediately"
    );
}

#[test]
fn text_input_ime_undo_and_scroll_area_interaction() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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

        let text_node = TextInput::new("")
            .placeholder("Type here")
            .width(px(240.0))
            .mount_with(&mut ctx, root, move |next| *tv.borrow_mut() = next, |_| {})
            .text_node();

        let scroll_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(240.0), px(80.0)),
            VisualStyle::default(),
        );
        let viewport = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, scroll_host)
            .viewport();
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
    let cmd = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyZ,
            state: KeyState::Down,
            modifiers: cmd,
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
    assert!(app.window(win).unwrap().scroll_offset(viewport).y.value() > 10.0);
}

#[test]
fn select_in_place_exit_no_scale_and_125dpi_gpu_snapshots() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "select-in-place-125dpi",
            LogicalSize::new(px(720.0), px(420.0)),
            ScaleFactor::new(1.25),
        )
        .expect("headless window");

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
        })
        .root();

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
        let scroll_vp = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, scroll_host)
            .viewport();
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
        .mount(&mut ctx, scroll_inner)
        .root();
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
    let pressed_motion = app.window(win).unwrap().node_motion(trigger);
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
        .top_popup_root()
        .expect("select popup open");
    let open_rect = app.window(win).unwrap().node_rect(popup_node).unwrap();
    let trig_rect = app.window(win).unwrap().node_rect(trigger).unwrap();
    assert!(
        (open_rect.origin.x.value() - trig_rect.origin.x.value()).abs() < 1.0
            && (open_rect.origin.y.value()
                - (trig_rect.origin.y.value() + trig_rect.size.height.value() + 4.0))
                .abs()
                < 1.0,
        "popup must sit flush beneath trigger: popup={open_rect:?}, trig={trig_rect:?}"
    );

    let third_opt = {
        let w = app.window(win).unwrap();
        let outer = w.first_child(popup_node).expect("scroll outer");
        let vp = w.first_child(outer).expect("scroll vp");
        let items_col = w.first_child(vp).expect("items col");
        w.children(items_col)
            .into_iter()
            .nth(2)
            .expect("Hyperliquid option")
    };
    let opt_pt = center_of(&app, win, third_opt);
    app.click(win, opt_pt.x.value(), opt_pt.y.value());
    assert_eq!(picked.borrow().as_slice(), &[2]);

    {
        let w = app.window_mut(win).unwrap();
        w.set_text(status_text, "Selected: Hyperliquid");
        let root = w.root();
        w.mark_layout_dirty(root);
        w.mark_scene_dirty();
    }

    app.step_window(win, 75.0).expect("mid-exit step");
    {
        let w = app.window(win).unwrap();
        assert!(w.is_alive(popup_node), "popup must still fade at 75ms");
        let mid_rect = w.node_rect(popup_node).unwrap();
        assert!(
            (mid_rect.origin.x.value() - open_rect.origin.x.value()).abs() < 0.5
                && (mid_rect.origin.y.value() - open_rect.origin.y.value()).abs() < 0.5,
            "mid-exit popup jumped to {:?} instead of staying at {:?}",
            mid_rect.origin,
            open_rect.origin
        );
        let opacity = w.node_motion(popup_node).opacity.expect("mid-exit opacity");
        assert!(
            opacity > 0.05 && opacity < 0.95,
            "mid-exit popup should be partially transparent, opacity={opacity}"
        );
        assert!(w.is_pointer_transparent(popup_node));
        assert_eq!(w.a11y_role(popup_node), None);
    }

    app.step_window(win, 120.0).expect("exit complete");
    assert!(
        !app.window(win).unwrap().is_alive(popup_node),
        "popup must be removed after exit animation finishes"
    );
    assert!(!app.window(win).unwrap().has_open_popups());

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
        .top_popup_root()
        .expect("scrolled popup");
    let sp_rect = app.window(win).unwrap().node_rect(scrolled_popup).unwrap();
    assert!(
        (sp_rect.origin.x.value() - scrolled_screen.origin.x.value()).abs() < 1.0
            && (sp_rect.origin.y.value()
                - (scrolled_screen.origin.y.value() + scrolled_screen.size.height.value() + 4.0))
                .abs()
                < 1.0,
        "scrolled Select popup must align with scrolled trigger screen rect: popup={sp_rect:?}, trig={scrolled_screen:?}"
    );
}

fn find_descendant_by_label(win: &ui::app::Window, root: NodeId, label: &str) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if win.a11y_label(node) == Some(label) {
            return Some(node);
        }
        stack.extend(win.children(node));
    }
    None
}

#[test]
fn overlay_enter_multiframe_syncs_hitboxes_clips_and_stationary_hover() {
    for scale in [ScaleFactor::ONE, ScaleFactor::new(1.5)] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "overlay-enter-hitbox-sync",
                LogicalSize::new(px(960.0), px(640.0)),
                scale,
            )
            .expect("window");

        let cancelled = Rc::new(Cell::new(0u32));
        let cancel_cb = Rc::clone(&cancelled);
        let (scrim, close_btn) = {
            let w = app.window_mut(win).expect("win");
            let mut ctx = UiContext::new(w, Theme::dark());
            let _root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
            let mh = ModalShell::new("Settings Test")
                .preset(ModalPreset::SplitPicker)
                .width(px(800.0))
                .mount(
                    &mut ctx,
                    Some(Box::new(move |_, _| {
                        cancel_cb.set(cancel_cb.get() + 1);
                    })),
                );
            let scrim = mh.scrim();
            let close_btn =
                find_descendant_by_label(ctx.window, scrim, "Close modal").expect("close button");
            (scrim, close_btn)
        };

        let f0 = app.step_window(win, 0.0).expect("frame 0");
        assert!(f0.did_paint);

        let close_rect = app
            .window(win)
            .expect("win")
            .node_rect(close_btn)
            .expect("close rect");
        let upper_right = LogicalPoint::new(
            px(close_rect.origin.x.0 + close_rect.size.width.0 - 2.0),
            px(close_rect.origin.y.0 + 2.0),
        );

        let hit_t0 = app.window(win).expect("win").hit_test(upper_right);
        assert!(
            hit_t0.is_none_or(|n| !app
                .window(win)
                .expect("win")
                .is_same_or_ancestor(close_btn, n)),
            "at t=0 scale=0.97 ty=+4, resting upper-right must not hit close_btn yet (scale={scale:?})"
        );

        app.inject_input(
            win,
            InputKind::PointerMove {
                position: upper_right,
                modifiers: Modifiers::empty(),
            },
        );
        assert!(!app.window(win).expect("win").is_hovered(close_btn));

        let rebuilds_before = app.batch_rebuilds(win);
        let f_mid = app.step_window(win, 50.0).expect("mid enter");
        assert!(f_mid.motion_only_update && !f_mid.did_layout && !f_mid.did_paint);

        let f_done = app.step_window(win, 120.0).expect("settled enter");
        assert!(f_done.motion_only_update && !f_done.did_layout && !f_done.did_paint);
        assert_eq!(app.batch_rebuilds(win), rebuilds_before);

        {
            let w = app.window(win).expect("win");
            assert!(w.is_alive(scrim));
            let hit_settled = w.hit_test(upper_right).expect("settled upper-right hit");
            assert!(
                w.is_same_or_ancestor(close_btn, hit_settled),
                "after enter settles via motion_only_update, resting upper-right must hit close_btn (scale={scale:?})"
            );
            assert!(
                w.is_hovered(close_btn),
                "stationary pointer must gain hover once overlay animates under it (scale={scale:?})"
            );
        }

        let move_out = app.inject_input(
            win,
            InputKind::PointerMove {
                position: upper_right,
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(move_out.cursor, Cursor::Pointer);

        app.click(win, upper_right.x.0, upper_right.y.0);
        assert_eq!(cancelled.get(), 1);
    }
}

#[test]
fn press_scale_button_edge_hold_does_not_oscillate() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "press-scale-edge",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let btn = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(24.0)))
                .align_center(),
        );
        Button::new("Wide Action Button")
            .tone(ButtonTone::Default)
            .size(ControlSize::Md)
            .mount(&mut ctx, root)
            .root()
    };

    app.step_window(win, 16.0).expect("initial");
    let rect = app
        .window(win)
        .expect("win")
        .node_rect(btn)
        .expect("btn rect");
    let edge_pt = LogicalPoint::new(
        px(rect.origin.x.0 + 0.5),
        px(rect.origin.y.0 + rect.size.height.0 * 0.5),
    );

    app.inject_input(
        win,
        InputKind::PointerMove {
            position: edge_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 150.0).expect("hover settle");
    assert!(app.window(win).expect("win").is_hovered(btn));

    app.inject_input(
        win,
        InputKind::PointerDown {
            position: edge_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..5 {
        let _ = app.step_window(win, 30.0).expect("hold frame");
        assert!(app.window(win).expect("win").is_hovered(btn));
    }
    let scale_x = app
        .window(win)
        .expect("win")
        .gpu_motion_slot(btn)
        .affine()
        .m00;
    assert!(
        (scale_x - 0.98).abs() < 0.01,
        "held button must settle stably at press_scale 0.98, got {scale_x}"
    );
    let settled = app.step_window(win, 30.0).expect("post-settle idle");
    assert!(
        settled.idle,
        "held press_scale button on 1px edge must become idle instead of oscillating"
    );
}
