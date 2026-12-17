use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use ui::{
    color::Color,
    controls::{
        button::Button,
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, ToastHost, ToastItem, ToastTone,
        },
        input::{SearchInput, SecretInput, TextInput},
        menu::{DropdownMenu, MenuEntry, MenuItem},
        overlay::{ModalPreset, ModalShell, Popover},
        select::{Combobox, Select, SelectOption},
        toggle::{CheckState, Checkbox, RadioGroup, RadioOption, Switch},
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    finance::metric::{FeedStatus, FeedStatusPill},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    text::{
        edit::{Selection, TextEditor},
        shaper::{TextShaper, TextStyle},
    },
    theme::{ControlSize, IconSize, MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{NodeId, WindowId},
};

fn make_app(w: f32, h: f32, scale: f32) -> (HeadlessApp, WindowId) {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "probe",
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::new(scale),
        )
        .expect("window");
    (app, win)
}

fn node_center(app: &HeadlessApp, win: WindowId, node: NodeId) -> (f32, f32) {
    let r = app.window(win).expect("win").node_screen_rect(node);
    (
        r.origin.x.0 + r.size.width.0 * 0.5,
        r.origin.y.0 + r.size.height.0 * 0.5,
    )
}

#[test]
fn probe1_overlay_portal_and_clear_children_survival() {
    let (mut app, win) = make_app(800.0, 600.0, 1.0);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let portal_before = app.portal_root(win).expect("portal");
    let (modal_panel, toast_root) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.window.root();
        let _ = ctx.mount_box(root, LayoutStyle::default().fill(), VisualStyle::default());
        let mut toast = ToastHost::mount(&mut ctx);
        toast.push(
            ctx.window,
            ToastItem::new(ToastTone::Success, "Saved"),
            &theme,
        );
        let modal = ModalShell::new("Settings")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        (modal.panel(), toast.root())
    };
    let _ = app.step_window(win, 16.0).expect("step");

    {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        w.clear_children(root);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = ctx.mount_box(root, LayoutStyle::default().fill(), VisualStyle::default());
    }
    let _ = app.step_window(win, 16.0).expect("step");

    let w = app.window(win).expect("win");
    assert_eq!(w.portal_root(), portal_before);
    assert!(w.is_alive(portal_before));
    assert!(w.is_alive(modal_panel));
    assert!(w.is_alive(toast_root));
    assert_eq!(w.open_overlay_count(), 1);
    assert_eq!(w.focus_trap_depth(), 1);
}

#[test]
fn probe1_non_modal_outside_click_swallows_underlying_button() {
    let (mut app, win) = make_app(900.0, 700.0, 1.0);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let underlying_clicks = Arc::new(AtomicUsize::new(0));
    let (under_btn, trigger) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let canvas = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
        let uc = Arc::clone(&underlying_clicks);
        let btn = Button::new("Underlying").mount_with(&mut ctx, canvas, move || {
            uc.fetch_add(1, Ordering::Relaxed);
        });
        let trig = Button::new("Trigger").mount(&mut ctx, canvas);
        Popover::new().animate_enter(false).open_anchored(
            &mut ctx,
            trig.root(),
            |c, p| {
                let _ = c.mount_text(
                    p,
                    "Pop",
                    TextRole::Body,
                    c.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
            },
            None,
        );
        (btn.root(), trig.root())
    };
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(app.open_overlay_count(win), 1);

    let (bx, by) = node_center(&app, win, under_btn);
    let down = app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(bx), px(by)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(bx), px(by)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(win, 16.0).expect("step");
    assert!(down.handled);
    assert_eq!(app.open_overlay_count(win), 0);
    assert_eq!(underlying_clicks.load(Ordering::Relaxed), 0);

    let _ = app.click(win, bx, by);
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(underlying_clicks.load(Ordering::Relaxed), 1);
    let _ = trigger;
}

#[test]
fn probe1_nested_modal_select_zorder_and_keyboard() {
    let (mut app, win) = make_app(900.0, 700.0, 1.0);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let (modal_handle, mut select_handle) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
        let modal = ModalShell::new("Modal")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let sel = Select::new(
            vec![
                SelectOption::new("a", "Alpha"),
                SelectOption::new("b", "Beta"),
                SelectOption::new("c", "Gamma"),
            ],
            Some(0),
        )
        .animate_enter(false)
        .mount(&mut ctx, modal.body());
        (modal, sel)
    };
    let _ = app.step_window(win, 16.0).expect("step");

    {
        let w = app.window_mut(win).expect("win");
        assert!(w.focus_node(select_handle.root(), true));
        assert!(select_handle.open(w, true));
    }
    let _ = app.step_window(win, 16.0).expect("step");

    assert_eq!(app.open_overlay_count(win), 2);
    assert_eq!(app.focus_trap_depth(win), 2);

    let beta_row = app
        .dump_dom(win)
        .into_iter()
        .find(|d| d.text.as_deref() == Some("Beta"))
        .expect("Beta text")
        .parent
        .expect("Beta row");
    let (beta_x, beta_y) = node_center(&app, win, beta_row);
    let hit = app
        .window(win)
        .expect("win")
        .hit_test(LogicalPoint::new(px(beta_x), px(beta_y)));
    assert!(
        hit.is_some_and(|n| app
            .window(win)
            .expect("win")
            .is_same_or_ancestor(beta_row, n)),
        "nested Select row should hit-test above modal scrim, got {hit:?}"
    );

    let _ = app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(select_handle.selected(), Some(0));
    assert!(select_handle.is_open());

    let _ = app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(select_handle.selected(), Some(1));
    assert!(!select_handle.is_open());
    assert_eq!(app.open_overlay_count(win), 1);
    assert_eq!(app.focused_node(win), Some(select_handle.root()));
    assert!(app.window(win).expect("win").is_alive(modal_handle.panel()));
}

#[test]
fn probe1_nested_modal_outside_click_swallows_modal_button() {
    let (mut app, win) = make_app(900.0, 700.0, 1.0);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let modal_btn_clicks = Arc::new(AtomicUsize::new(0));
    let (modal_save_btn, mut select_handle) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
        let modal = ModalShell::new("Modal")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let sel = Select::new(
            vec![
                SelectOption::new("a", "Alpha"),
                SelectOption::new("b", "Beta"),
            ],
            Some(0),
        )
        .animate_enter(false)
        .mount(&mut ctx, modal.body());
        let mc = Arc::clone(&modal_btn_clicks);
        let save = Button::new("Save").mount_with(&mut ctx, modal.body(), move || {
            mc.fetch_add(1, Ordering::Relaxed);
        });
        (save.root(), sel)
    };
    let _ = app.step_window(win, 16.0).expect("step");

    {
        let w = app.window_mut(win).expect("win");
        assert!(select_handle.open(w, true));
    }
    let _ = app.step_window(win, 16.0).expect("step");
    let (sx, sy) = node_center(&app, win, modal_save_btn);
    let _ = app.click(win, sx, sy);
    let _ = app.step_window(win, 16.0).expect("step");
    assert!(!select_handle.is_open());
    assert_eq!(modal_btn_clicks.load(Ordering::Relaxed), 0);
}

#[test]
fn probe1_nested_modal_dropdown_menu_keyboard_and_esc() {
    let (mut app, win) = make_app(900.0, 700.0, 1.0);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let picked = Arc::new(Mutex::new(None));
    let picked2 = Arc::clone(&picked);
    let (modal, btn_root) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
        let modal = ModalShell::new("Actions")
            .preset(ModalPreset::Form)
            .animate_enter(false)
            .mount(&mut ctx, None);
        let btn = Button::new("Open menu").mount(&mut ctx, modal.body());
        let _ = ctx.window.focus_node(btn.root(), true);
        let _ = DropdownMenu::new(vec![
            MenuEntry::Item(MenuItem::new("one", "One")),
            MenuEntry::Item(MenuItem::new("two", "Two")),
        ])
        .open(&mut ctx, btn.root(), move |id| {
            *picked2.lock().expect("lock") = Some(id);
        });
        (modal, btn.root())
    };
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(app.open_overlay_count(win), 2);

    let _ = app.key_tap(win, KeyCode::ArrowDown, Modifiers::empty());
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(*picked.lock().expect("lock"), None);

    let _ = app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(picked.lock().expect("lock").as_deref(), Some("two"));
    assert_eq!(app.open_overlay_count(win), 1);
    assert_eq!(app.focused_node(win), Some(btn_root));
    assert!(app.window(win).expect("win").is_alive(modal.panel()));
}

#[test]
fn probe1_combobox_live_filter_no_keystroke_lag() {
    let (mut app, win) = make_app(900.0, 700.0, 1.0);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let options: Vec<SelectOption> = (0..15)
        .map(|i| SelectOption::new(format!("id_{i}"), format!("Asset {i:02}")))
        .collect();

    let mut combo = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
        Combobox::new(options, Some(0))
            .animate_enter(false)
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(win, 16.0).expect("step");

    {
        let w = app.window_mut(win).expect("win");
        assert!(w.focus_node(combo.root(), true));
        assert!(combo.open(w, true));
    }
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(app.open_overlay_count(win), 1);

    let _ = app.type_text(win, "12");
    let _ = app.step_window(win, 16.0).expect("step");
    let _ = app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(combo.selected(), Some(12));
    assert!(!combo.is_open());
    assert_eq!(app.open_overlay_count(win), 0);
    assert_eq!(app.focused_node(win), Some(combo.root()));
}

#[test]
fn probe2_secret_input_utf8_masking_and_clipboard() {
    let mut shaper = TextShaper::new();
    let ts = TextStyle::default().with_size(px(13.0));

    let mut ed = TextEditor::new().with_masked(true);
    let sample = "a🔒中é🚀b";
    assert!(ed.insert_text(sample, 100));
    assert_eq!(ed.display_text(), "••••••");
    assert_eq!(ed.text(), sample);

    let disp = ed.display_text();
    let laid = shaper.shape(&disp, &[], &ts, None);
    for (idx, _) in sample.char_indices() {
        let db = ed.buffer_byte_to_display_byte(idx);
        assert_eq!(db, sample[..idx].chars().count() * '\u{2022}'.len_utf8());
        assert_eq!(ed.display_byte_to_buffer_byte(db), idx);
    }
    let _ = ed.caret_rect(&laid);
    ed.select_all();
    assert_eq!(ed.selection_rects(&laid).len(), 1);

    ed.selection = Selection::collapsed(ed.buffer.len());
    assert!(ed.backspace(false, 400));
    assert_eq!(ed.text(), "a🔒中é🚀");
    assert_eq!(ed.display_text(), "•••••");
    assert!(ed.backspace(false, 500));
    assert_eq!(ed.text(), "a🔒中é");
    assert_eq!(ed.display_text(), "••••");

    let (mut app, win) = make_app(500.0, 200.0, 1.0);
    let theme = Theme::dark();
    let (plain_src, secret, plain_dst) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let src = TextInput::new("SAFE_CLIPBOARD")
            .width(px(260.0))
            .mount(&mut ctx, root);
        let sec = SecretInput::new("").width(px(260.0)).mount(&mut ctx, root);
        let dst = TextInput::new("").width(px(260.0)).mount(&mut ctx, root);
        (src, sec, dst)
    };
    let _ = app.step_window(win, 16.0).expect("step");

    let mod_key = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    {
        let w = app.window_mut(win).expect("win");
        assert!(plain_src.focus(w));
    }
    let _ = app.key_tap(win, KeyCode::KeyA, mod_key);
    let _ = app.key_tap(win, KeyCode::KeyC, mod_key);

    {
        let w = app.window_mut(win).expect("win");
        assert!(secret.focus(w));
    }
    let _ = app.type_text(win, sample);
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(secret.value(app.window(win).expect("win")), sample);
    {
        let w = app.window(win).expect("win");
        assert_eq!(w.text(secret.text_node()), Some("••••••"));
        assert_eq!(w.a11y_value(secret.text_node()), Some("••••••"));
    }
    assert_eq!(app.ime_snapshot(win).expect("ime").editor.text, "••••••");

    let _ = app.key_tap(win, KeyCode::KeyA, mod_key);
    let _ = app.key_tap(win, KeyCode::KeyC, mod_key);
    let _ = app.key_tap(win, KeyCode::KeyX, mod_key);
    assert_eq!(secret.value(app.window(win).expect("win")), sample);

    {
        let w = app.window_mut(win).expect("win");
        assert!(plain_dst.focus(w));
    }
    let _ = app.key_tap(win, KeyCode::KeyV, mod_key);
    assert_eq!(
        plain_dst.value(app.window(win).expect("win")),
        "SAFE_CLIPBOARD"
    );

    {
        let w = app.window_mut(win).expect("win");
        assert!(secret.focus(w));
    }
    let _ = app.key_tap(win, KeyCode::End, Modifiers::empty());
    let _ = app.key_tap(win, KeyCode::Backspace, Modifiers::empty());
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(secret.value(app.window(win).expect("win")), "a🔒中é🚀");
    assert_eq!(
        app.window(win).expect("win").text(secret.text_node()),
        Some("•••••")
    );

    let _ = app.ime_preedit(win, "かん", Some(0..6), Default::default(), None);
    let _ = app.ime_commit(win, "漢", None);
    let _ = app.step_window(win, 16.0).expect("step");
    assert_eq!(secret.value(app.window(win).expect("win")), "a🔒中é🚀漢");
    assert_eq!(
        app.window(win).expect("win").text(secret.text_node()),
        Some("••••••")
    );
}

#[test]
fn probe3_multi_dpi_flex_row_parity_and_search_boundary_invalidation() {
    for dpr in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        let (mut app, win) = make_app(800.0, 400.0, dpr);
        let theme = Theme::dark();
        let mut check_nodes = Vec::new();
        {
            let w = app.window_mut(win).expect("win");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
            let col = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .column()
                    .gap(px(0.0), px(8.0))
                    .padding(LogicalEdges::all(px(12.0))),
                VisualStyle::default(),
            );
            for row_h in [24.0_f32, 28.0, 32.0, 36.0] {
                let row = ctx.mount_box(
                    col,
                    LayoutStyle::default()
                        .row()
                        .height(px(row_h))
                        .align_center()
                        .gap(px(8.0), px(0.0)),
                    VisualStyle::default(),
                );
                let _ = ctx.mount_text(
                    row,
                    "Label",
                    TextRole::ControlLabel,
                    ctx.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
                for icon_sz in [IconSize::Xs, IconSize::Sm, IconSize::Md, IconSize::Lg] {
                    if icon_sz.px().0 <= row_h {
                        let ic = Icon::new(IconName::Search)
                            .size(icon_sz.px())
                            .color(ctx.theme.palette.text_primary)
                            .mount(&mut ctx, row);
                        check_nodes.push((row_h, icon_sz.px().0, row, ic));
                    }
                }
                let indicator = ctx.mount_box(
                    row,
                    LayoutStyle::default()
                        .size(px(16.0), px(16.0))
                        .flex_shrink(0.0),
                    VisualStyle::default()
                        .with_background(ctx.theme.palette.accent)
                        .with_radius(ctx.theme.radius.base),
                );
                check_nodes.push((row_h, 16.0, row, indicator));
                let chk = Checkbox::new("Chk", CheckState::Checked)
                    .size(ControlSize::Sm)
                    .mount_with(&mut ctx, row, || {});
                check_nodes.push((row_h, 16.0, chk.root(), chk.box_node()));
                let sw = Switch::new(true)
                    .size(ControlSize::Sm)
                    .mount_with(&mut ctx, row, || {});
                check_nodes.push((row_h, 16.0, sw.root(), sw.track()));
                let rg = RadioGroup::new(
                    vec![RadioOption::new("a", "A"), RadioOption::new("b", "B")],
                    Some(0),
                )
                .size(ControlSize::Sm)
                .mount_with(&mut ctx, row, |_| {});
                check_nodes.push((row_h, 16.0, row, rg.root()));
            }
        }
        let _ = app.step_window(win, 16.0).expect("step");
        let w = app.window(win).expect("win");
        for (row_h, item_sz, row, node) in check_nodes {
            let r_geom = w.node_geometry(row).expect("row geom");
            let n_geom = w.node_geometry(node).expect("node geom");
            let p_dev = r_geom.device_rect;
            let n_dev = n_geom.device_rect;
            let p_h = p_dev[3] - p_dev[1];
            let n_h = n_dev[3] - n_dev[1];
            let n_w = n_dev[2] - n_dev[0];
            if item_sz <= 24.0 && n_w <= (24.0 * dpr).round() as i32 + 1 && (n_w - n_h).abs() <= 1 {
                assert_eq!(
                    (p_h ^ n_h) & 1,
                    0,
                    "parity mismatch at dpr={dpr} row_h={row_h} item_sz={item_sz}: p_h={p_h} n_h={n_h}"
                );
                let top_gap = n_dev[1] - p_dev[1];
                let bot_gap = p_dev[3] - n_dev[3];
                assert_eq!(
                    top_gap, bot_gap,
                    "centering drift at dpr={dpr} row_h={row_h} item_sz={item_sz}: top={top_gap} bot={bot_gap}"
                );
            }
        }
    }

    let (mut app, win) = make_app(1000.0, 700.0, 1.25);
    let theme = Theme::dark();
    let search = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let outer_boundary = ctx.mount_box(
            ctx.window.root(),
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let header_slot = ctx.mount_box(
            outer_boundary,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let header = ctx.mount_box(
            header_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(16.0), px(10.0)))
                .justify_between()
                .align_center(),
            VisualStyle::default(),
        );
        let right = ctx.mount_box(
            header,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        SearchInput::new("")
            .placeholder("Filter...")
            .size(ControlSize::Sm)
            .width(px(250.0))
            .mount(&mut ctx, right)
    };
    let _ = app.step_until_idle(win, 16.0, 5).expect("idle");
    let clear_before = app
        .window(win)
        .expect("win")
        .node_geometry(search.clear_button())
        .expect("clear geom");
    assert!(clear_before.local_rect.size.width.0 <= 0.1);

    {
        let w = app.window_mut(win).expect("win");
        assert!(search.focus(w));
    }
    let _ = app.type_text(win, "btc");
    let _ = app.step_window(win, 16.0).expect("step");

    let w = app.window(win).expect("win");
    let clear_after = w
        .node_geometry(search.clear_button())
        .expect("clear geom after");
    assert!(
        clear_after.local_rect.size.width.0 >= 19.0 && clear_after.local_rect.size.height.0 >= 19.0,
        "clear_btn geometry failed to update immediately: {:?}",
        clear_after
    );
    let root_rect = w.node_rect(search.root()).expect("search root rect");
    assert!(clear_after.world_rect.origin.x.0 > root_rect.origin.x.0);
    assert!(
        clear_after.world_rect.origin.x.0 + clear_after.world_rect.size.width.0
            <= root_rect.origin.x.0 + root_rect.size.width.0 + 1.0
    );

    let (cx, cy) = node_center(&app, win, search.clear_button());
    let _ = app.click(win, cx, cy);
    let _ = app.step_window(win, 16.0).expect("step");
    let clear_cleared = app
        .window(win)
        .expect("win")
        .node_geometry(search.clear_button())
        .expect("clear geom cleared");
    assert!(clear_cleared.local_rect.size.width.0 <= 0.1);
}

#[test]
fn probe4_decoupled_semantic_colors_across_market_schemes() {
    let expected_success = Color::hex(0x3CCB8C);
    let expected_danger = Color::hex(0xEF6E78);

    let intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
    });

    assert_eq!(intl.palette.success, expected_success);
    assert_eq!(asia.palette.success, expected_success);
    assert_eq!(intl.palette.danger, expected_danger);
    assert_eq!(asia.palette.danger, expected_danger);
    assert_eq!(intl.palette.market_up, expected_success);
    assert_eq!(intl.palette.market_down, expected_danger);
    assert_eq!(asia.palette.market_up, expected_danger);
    assert_eq!(asia.palette.market_down, expected_success);

    let collect = |theme: Arc<Theme>| {
        let (mut app, win) = make_app(600.0, 400.0, 1.0);
        let nodes = {
            let w = app.window_mut(win).expect("win");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default());
            let b_succ = Badge::new("OK")
                .tone(BadgeTone::Success)
                .mount(&mut ctx, root);
            let b_up = Badge::new("+1%").tone(BadgeTone::Up).mount(&mut ctx, root);
            let b_dn = Badge::new("-1%")
                .tone(BadgeTone::Down)
                .mount(&mut ctx, root);
            let alert = AlertBanner::new("Done", AlertTone::Success).mount(&mut ctx, root);
            let pb_succ = ProgressBar::new(0.5)
                .tone(BadgeTone::Success)
                .mount(&mut ctx, root);
            let pb_dng = ProgressBar::new(0.5)
                .tone(BadgeTone::Danger)
                .mount(&mut ctx, root);
            let feed = FeedStatusPill::new(FeedStatus::Connected {
                latency_ms: 10,
                hz: 60,
            })
            .mount(&mut ctx, root);
            (
                b_succ.root(),
                b_up.root(),
                b_dn.root(),
                alert.root(),
                pb_succ.root(),
                pb_dng.root(),
                feed,
            )
        };
        let _ = app.step_window(win, 16.0).expect("step");
        let w = app.window(win).expect("win");
        let child_bg = |parent: NodeId| {
            let ch = w.children(parent);
            w.visual_style(ch[0]).expect("vis").background
        };
        let border_col = |n: NodeId| w.visual_style(n).expect("vis").border.color;
        (
            border_col(nodes.0),
            border_col(nodes.1),
            border_col(nodes.2),
            border_col(nodes.3),
            child_bg(nodes.4),
            child_bg(nodes.5),
            border_col(nodes.6),
        )
    };

    let c_intl = collect(Arc::clone(&intl));
    let c_asia = collect(Arc::clone(&asia));

    assert_eq!(c_intl.0, expected_success.with_opacity(0.32));
    assert_eq!(c_asia.0, expected_success.with_opacity(0.32));
    assert_eq!(c_intl.3, expected_success.with_opacity(0.32));
    assert_eq!(c_asia.3, expected_success.with_opacity(0.32));
    assert_eq!(c_intl.4, expected_success);
    assert_eq!(c_asia.4, expected_success);
    assert_eq!(c_intl.5, expected_danger);
    assert_eq!(c_asia.5, expected_danger);
    assert_eq!(c_intl.6, expected_success.with_opacity(0.32));
    assert_eq!(c_asia.6, expected_success.with_opacity(0.32));

    assert_eq!(c_intl.1, expected_success.with_opacity(0.32));
    assert_eq!(c_asia.1, expected_danger.with_opacity(0.32));
    assert_eq!(c_intl.2, expected_danger.with_opacity(0.32));
    assert_eq!(c_asia.2, expected_success.with_opacity(0.32));
}
