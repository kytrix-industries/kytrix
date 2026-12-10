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
    interaction::PopupSide,
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    tree::{NodeId, ScrollAxes},
};
use ui_kit::prelude::*;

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
    let (glass_btn, loading_btn) = {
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
        let c_load = Rc::clone(&clicks);
        let loading_btn = Button::new("Sending")
            .tone(ButtonTone::Primary)
            .loading(true)
            .mount_with(&mut ctx, root, move || {
                c_load.set(c_load.get() + 100);
            });
        (default_btn, loading_btn)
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
    let slot_mid = {
        let w = app.window(win).expect("win");
        w.motion.get(w.motion.slot_of(glass_btn))
    };
    assert!(
        slot_mid.rim_boost() > 1.05,
        "Default Button hover must boost top-weighted control rim"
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

    let load_pt = center_of(&app, win, loading_btn);
    app.click(win, load_pt.x.value(), load_pt.y.value());
    assert_eq!(clicks.get(), 1, "Loading button must block clicks");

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
        let (scrim, modal, _, pid) = Dialog::new("Glass Modal")
            .description("Testing enter and exit frosted lifecycle")
            .mount_full(&mut ctx, win_root, || {}, || {}, None);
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
    let (pop_node, pop_pid) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, reduced_theme.clone());
        let root = ctx.root();
        Popover::new(
            LogicalRect::new(px(120.0), px(80.0), px(100.0), px(26.0)),
            px(180.0),
        )
        .mount(&mut ctx, root, None)
    };
    app.step_window(win, 16.0).expect("popover mounted");
    assert!(app.window(win).expect("win").tree.is_alive(pop_node));
    {
        let w = app.window_mut(win).expect("win");
        Popover::dismiss(w, pop_node, pop_pid, PopupSide::Bottom, &reduced_theme);
    }
    assert!(
        !app.window(win).expect("win").tree.is_alive(pop_node),
        "Under reduce_motion, overlay dismissal must remove immediately"
    );
}

#[test]
fn text_input_numeric_slider_scroll_split_tree_and_grid_interactions() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "controls-interactive",
            LogicalSize::new(px(720.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let text_val = Rc::new(RefCell::new(SmolStr::new_static("")));
    let num_val = Rc::new(RefCell::new(SmolStr::new_static("100.0")));
    let slider_val = Rc::new(Cell::new(0.25f32));
    let split_ratio = Rc::new(Cell::new(0.5f32));
    let tree_toggled = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
    let sorted_col = Rc::new(Cell::new(Option::<usize>::None));
    let picked_swatch = Rc::new(Cell::new(Option::<usize>::None));

    let tv = Rc::clone(&text_val);
    let nv = Rc::clone(&num_val);
    let sv = Rc::clone(&slider_val);
    let sr = Rc::clone(&split_ratio);
    let tt = Rc::clone(&tree_toggled);
    let sc = Rc::clone(&sorted_col);
    let ps = Rc::clone(&picked_swatch);

    let (
        text_node,
        num_node,
        slider_node,
        scroll_handle,
        sash_node,
        branch_node,
        swatch_node,
        grid_root,
    ) = {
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

        let (_, num_node) = NumericInput::new("100.0")
            .step(2.5)
            .range(0.0, 200.0)
            .width(px(180.0))
            .mount_with(&mut ctx, root, move |next| *nv.borrow_mut() = next);

        let slider_node = Slider::new(0.25)
            .width(px(200.0))
            .mount_with(&mut ctx, root, move |v| sv.set(v));

        let scroll_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(240.0), px(80.0)),
            VisualStyle::default(),
        );
        let scroll_handle = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount_with_handle(&mut ctx, scroll_host, None);
        for _ in 0..10 {
            ctx.mount_box(
                scroll_handle.viewport,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(24.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
        }

        let sp_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(300.0), px(50.0)),
            VisualStyle::default(),
        );
        let (_, _, sash_node, _) =
            SplitPane::horizontal(0.5).mount_with(&mut ctx, sp_host, move |r| sr.set(r));

        let (_, tree_nodes) = TreeView::new(vec![TreeItem::branch(
            "crypto",
            "Crypto",
            true,
            vec![TreeItem::leaf("btc", "BTC-PERP")],
        )])
        .mount_with(&mut ctx, root, move |id| tt.borrow_mut().push(id), |_| {});
        let branch_node = tree_nodes[0];

        let picker = ColorPicker::from_series(&ctx, 0);
        let (_, swatches) = picker.mount_with(&mut ctx, root, move |i| ps.set(Some(i)));
        let swatch_node = swatches[2];

        let model = DataGridModel::uniform(3, px(24.0), px(90.0));
        let (grid_root, _, _) = DataGrid::new(vec![
            GridColumn::new("sym", "Symbol", 1.0),
            GridColumn::new("px", "Price", 1.0).numeric(),
        ])
        .on_sort(move |c| sc.set(Some(c)))
        .mount_virtual(&mut ctx, root, &model, |c, cell, row, col, _| {
            c.mount_text(
                cell,
                if col == 0 { "BTC" } else { "94284" },
                TextRole::Body,
                c.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            let _ = row;
        });

        (
            text_node,
            num_node,
            slider_node,
            scroll_handle,
            sash_node,
            branch_node,
            swatch_node,
            grid_root,
        )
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

    let np = center_of(&app, win, num_node);
    app.click(win, np.x.value(), np.y.value());
    app.key_tap(win, KeyCode::ArrowUp, Modifiers::empty());
    assert_eq!(num_val.borrow().as_str(), "102.5");

    let sg = app
        .window(win)
        .expect("win")
        .tree
        .geometry(slider_node)
        .expect("slider geom")
        .world_rect;
    let drag_x = sg.origin.x.value() + sg.size.width.value() * 0.75;
    let drag_y = sg.origin.y.value() + sg.size.height.value() * 0.5;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sg.origin.x.value() + 20.0), px(drag_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(drag_x), px(drag_y)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(drag_x), px(drag_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(
        (slider_val.get() - 0.75).abs() < 0.03,
        "Slider drag should update value to ~0.75, got {}",
        slider_val.get()
    );

    let vp_pt = center_of(&app, win, scroll_handle.viewport);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: vp_pt,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let synced = scroll_handle.sync_scrollbar(app.window_mut(win).expect("win"));
    assert!(synced, "ScrollArea sync_scrollbar must update live thumb");
    app.step_window(win, 16.0).expect("after scroll sync");
    let spacer_h = app
        .window(win)
        .expect("win")
        .tree
        .geometry(scroll_handle.spacer.expect("spacer"))
        .expect("spacer geom")
        .local_rect
        .size
        .height
        .value();
    assert!(
        spacer_h > 5.0,
        "ScrollArea scrollbar thumb must move down after scrolling, spacer_h={spacer_h}"
    );

    let sash_pt = center_of(&app, win, sash_node);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: sash_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sash_pt.x.value() + 60.0), sash_pt.y),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sash_pt.x.value() + 60.0), sash_pt.y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(
        split_ratio.get() > 0.65,
        "SplitPane sash drag must shift ratio > 0.65, got {}",
        split_ratio.get()
    );

    let bp = center_of(&app, win, branch_node);
    app.click(win, bp.x.value(), bp.y.value());
    assert_eq!(tree_toggled.borrow().len(), 1);
    assert_eq!(tree_toggled.borrow()[0].as_str(), "crypto");

    let swp = center_of(&app, win, swatch_node);
    app.click(win, swp.x.value(), swp.y.value());
    assert_eq!(picked_swatch.get(), Some(2));

    let hdr_row = app
        .window(win)
        .expect("win")
        .tree
        .first_child(grid_root)
        .expect("grid header");
    let first_col = app
        .window(win)
        .expect("win")
        .tree
        .first_child(hdr_row)
        .expect("first header cell");
    let hp = center_of(&app, win, first_col);
    app.click(win, hp.x.value(), hp.y.value());
    assert_eq!(
        sorted_col.get(),
        Some(0),
        "Clicking DataGrid column header must trigger on_sort"
    );
}

#[test]
fn slider_split_pane_and_scroll_area_live_drag_geometry_and_125_dpi_accuracy() {
    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "live-drag-125dpi",
            LogicalSize::new(px(760.0), px(520.0)),
            ScaleFactor::new(1.25),
        )
        .expect("window");

    let slider_events = Rc::new(RefCell::new(Vec::<f32>::new()));
    let split_h_events = Rc::new(RefCell::new(Vec::<f32>::new()));
    let split_v_events = Rc::new(RefCell::new(Vec::<f32>::new()));
    let sl_ev = Rc::clone(&slider_events);
    let sph_ev = Rc::clone(&split_h_events);
    let spv_ev = Rc::clone(&split_v_events);

    let (
        slider_host,
        slider_fill,
        slider_thumb,
        sh_container,
        sh_first,
        sh_sash,
        sh_second,
        sv_container,
        sv_first,
        sv_sash,
        sv_second,
        scroll_handle,
    ) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(0.0), px(14.0)),
        );

        let sl_host = Slider::new(0.0)
            .width(px(240.0))
            .label("Leverage")
            .mount_with(&mut ctx, root, move |v| sl_ev.borrow_mut().push(v));
        let sl_track = ctx.window.tree.first_child(sl_host).expect("track");
        let sl_fill = ctx.window.tree.next_sibling(sl_track).expect("fill");
        let sl_thumb = ctx.window.tree.next_sibling(sl_fill).expect("thumb");

        let sp_h_wrap = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(406.0), px(100.0)),
            VisualStyle::default(),
        );
        let (sh_c, sh_a, sh_s, sh_b) =
            SplitPane::horizontal(0.42).mount_with(&mut ctx, sp_h_wrap, move |r| {
                sph_ev.borrow_mut().push(r);
            });
        ctx.mount_text(
            sh_a,
            "Short",
            TextRole::Label,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            sh_b,
            "A much longer right-hand pane label that must not bias initial ratio or prevent shrinking",
            TextRole::Label,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );

        let sp_v_wrap = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(300.0), px(146.0)),
            VisualStyle::default(),
        );
        let (sv_c, sv_a, sv_s, sv_b) =
            SplitPane::vertical(0.40).mount_with(&mut ctx, sp_v_wrap, move |r| {
                spv_ev.borrow_mut().push(r);
            });

        let scr_wrap = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(220.0), px(100.0)),
            VisualStyle::default(),
        );
        let scr_h = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .mount_with_handle(&mut ctx, scr_wrap, None);
        for _ in 0..16 {
            ctx.mount_box(
                scr_h.viewport,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(24.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
        }

        (
            sl_host, sl_fill, sl_thumb, sh_c, sh_a, sh_s, sh_b, sv_c, sv_a, sv_s, sv_b, scr_h,
        )
    };

    app.step_window(win, 16.0).expect("initial 125% layout");

    let initial_fill_w = app
        .window(win)
        .unwrap()
        .tree
        .geometry(slider_fill)
        .unwrap()
        .world_rect
        .size
        .width
        .value();
    assert_eq!(initial_fill_w, 0.0, "0% slider must start with hidden fill");

    let sl_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(slider_host)
        .unwrap()
        .world_rect;
    let sl_y = sl_rect.origin.y.value() + sl_rect.size.height.value() * 0.5;
    let down_x = sl_rect.origin.x.value() + 6.0 + 228.0 * 0.25;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(down_x), px(sl_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("after slider down");
    assert_eq!(
        app.window(win).unwrap().interaction.pointer_capture(),
        Some(slider_host)
    );
    let thumb_x_25 = app
        .window(win)
        .unwrap()
        .tree
        .geometry(slider_thumb)
        .unwrap()
        .world_rect
        .origin
        .x
        .value();
    assert!(
        ((thumb_x_25 + 6.0) - down_x).abs() < 1.5,
        "thumb center must align with pointer at 25%: thumb_cx={} down_x={}",
        thumb_x_25 + 6.0,
        down_x
    );

    let mut prev_thumb_x = thumb_x_25;
    for target_r in [0.50f32, 0.80, 1.0] {
        let mx = sl_rect.origin.x.value() + 6.0 + 228.0 * target_r;
        app.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(mx), px(sl_y)),
                modifiers: Modifiers::empty(),
            },
        );
        app.step_window(win, 16.0).expect("slider drag step");
        let cur_tx = app
            .window(win)
            .unwrap()
            .tree
            .geometry(slider_thumb)
            .unwrap()
            .world_rect
            .origin
            .x
            .value();
        let cur_fw = app
            .window(win)
            .unwrap()
            .tree
            .geometry(slider_fill)
            .unwrap()
            .world_rect
            .size
            .width
            .value();
        assert!(
            cur_tx > prev_thumb_x + 15.0,
            "thumb must keep moving across frames: prev={prev_thumb_x} cur={cur_tx}"
        );
        assert!(
            ((cur_tx + 6.0) - mx).abs() < 1.5,
            "thumb center must track pointer 1:1 at {target_r}: cx={} mx={mx}",
            cur_tx + 6.0
        );
        assert!(
            cur_fw > 20.0,
            "fill bar must expand live during drag: cur_fw={cur_fw}"
        );
        prev_thumb_x = cur_tx;
    }

    let up_out = app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(700.0), px(490.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(up_out.cursor, ui_core::style::Cursor::Default);
    assert_eq!(app.window(win).unwrap().interaction.pointer_capture(), None);
    assert!(!app.window(win).unwrap().interaction.is_hovered(slider_host));
    assert!(
        slider_events.borrow().len() >= 4,
        "slider must emit continuous events across drag frames"
    );

    let sh_c_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sh_container)
        .unwrap()
        .world_rect;
    let init_a_w = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sh_first)
        .unwrap()
        .world_rect
        .size
        .width
        .value();
    let expected_init_a = (sh_c_rect.size.width.value() - 6.0) * 0.42;
    assert!(
        (init_a_w - expected_init_a).abs() < 1.5,
        "SplitPane initial left pane width must match ratio despite uneven text: got={init_a_w} expected={expected_init_a}"
    );

    let sash_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sh_sash)
        .unwrap()
        .world_rect;
    let grab_x = sash_rect.origin.x.value() + sash_rect.size.width.value() * 0.5 + 2.0;
    let sash_y = sash_rect.origin.y.value() + sash_rect.size.height.value() * 0.5;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(grab_x), px(sash_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("after split down");
    assert_eq!(
        app.window(win).unwrap().interaction.pointer_capture(),
        Some(sh_sash)
    );

    let mut prev_sash_x = sash_rect.origin.x.value();
    for dx in [30.0f32, 70.0, 120.0] {
        app.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(grab_x + dx), px(sash_y)),
                modifiers: Modifiers::empty(),
            },
        );
        app.step_window(win, 16.0).expect("split drag step");
        let cur_sash = app
            .window(win)
            .unwrap()
            .tree
            .geometry(sh_sash)
            .unwrap()
            .world_rect;
        let cur_a = app
            .window(win)
            .unwrap()
            .tree
            .geometry(sh_first)
            .unwrap()
            .world_rect;
        let cur_b = app
            .window(win)
            .unwrap()
            .tree
            .geometry(sh_second)
            .unwrap()
            .world_rect;
        assert!(
            cur_sash.origin.x.value() > prev_sash_x + 20.0,
            "sash must continuously follow drag: prev={prev_sash_x} cur={}",
            cur_sash.origin.x.value()
        );
        let expected_sash_x = sash_rect.origin.x.value() + dx;
        assert!(
            (cur_sash.origin.x.value() - expected_sash_x).abs() < 2.0,
            "sash must track grab offset 1:1 without initial jump: got={} expected={expected_sash_x}",
            cur_sash.origin.x.value()
        );
        assert!(
            cur_a.size.width.value() > cur_b.size.width.value() || dx < 40.0,
            "left pane must grow as sash drags right"
        );
        prev_sash_x = cur_sash.origin.x.value();
    }
    let split_up = app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(720.0), px(500.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(split_up.cursor, ui_core::style::Cursor::Default);
    assert_eq!(app.window(win).unwrap().interaction.pointer_capture(), None);
    assert!(!app.window(win).unwrap().interaction.is_hovered(sh_sash));
    assert_eq!(split_h_events.borrow().len(), 3);

    let sv_sash_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sv_sash)
        .unwrap()
        .world_rect;
    let sv_c_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sv_container)
        .unwrap()
        .world_rect;
    let sv_x = sv_sash_rect.origin.x.value() + sv_sash_rect.size.width.value() * 0.5;
    let sv_y = sv_sash_rect.origin.y.value() + sv_sash_rect.size.height.value() * 0.5;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sv_x), px(sv_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sv_x), px(sv_y + 35.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("vertical split drag");
    let sv_a_h = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sv_first)
        .unwrap()
        .world_rect
        .size
        .height
        .value();
    let sv_b_h = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sv_second)
        .unwrap()
        .world_rect
        .size
        .height
        .value();
    assert!(
        sv_a_h > sv_b_h && sv_c_rect.size.height.value() > 140.0,
        "vertical SplitPane drag must grow top pane: a_h={sv_a_h} b_h={sv_b_h}"
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sv_x), px(sv_y + 35.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!split_v_events.borrow().is_empty());

    let trk = scroll_handle.track.expect("scroll track");
    let trk_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(trk)
        .unwrap()
        .world_rect;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(
                px(trk_rect.origin.x.value() + 3.0),
                px(trk_rect.origin.y.value() + trk_rect.size.height.value() * 0.6),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).expect("scroll track drag");
    let scr_off_y = app
        .window(win)
        .unwrap()
        .scroll
        .offset(scroll_handle.viewport)
        .y
        .value();
    assert!(
        scr_off_y > 100.0,
        "ScrollArea without external callback must scroll natively when dragging track, got {scr_off_y}"
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(
                px(trk_rect.origin.x.value() + 3.0),
                px(trk_rect.origin.y.value()),
            ),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
}

#[test]
fn slider_and_split_pane_drag_wgpu_125_dpi_visual_snapshots() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "drag-visual-125dpi",
            LogicalSize::new(px(520.0), px(280.0)),
            ScaleFactor::new(1.25),
        )
        .expect("wgpu window");

    let (slider_host, sash_node, badge_text, sub_text) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(14.0)))
                .gap(px(0.0), px(12.0)),
        );

        let sl_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, root);
        PanelHeader::new("Slider Live Drag (125% DPI)")
            .subtitle("Direct &mut Window Mutation")
            .mount(&mut ctx, sl_panel);
        let sl_row = ctx.mount_box(
            sl_panel,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(12.0)))
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        let sl_host = Slider::new(0.25).width(px(260.0)).mount(&mut ctx, sl_row);
        let badge = Badge::new("25%")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, sl_row);
        let badge_txt = ctx.window.tree.last_child(badge).expect("badge text");

        let sp_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, root);
        let (sp_hdr, _) = PanelHeader::new("SplitPane Live Drag (125% DPI)")
            .subtitle("Ratio 42% / 58%")
            .mount(&mut ctx, sp_panel);
        let sub_txt = ctx
            .window
            .tree
            .first_child(sp_hdr)
            .and_then(|l| ctx.window.tree.last_child(l))
            .expect("subtitle text");
        let sp_host = ctx.mount_box(
            sp_panel,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(96.0))
                .padding(LogicalEdges::all(px(8.0))),
            VisualStyle::default(),
        );
        let (_, left, sash, right) = SplitPane::horizontal(0.42).mount(&mut ctx, sp_host);
        let l_box = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(px(8.0))),
            )
            .mount(&mut ctx, left);
        ctx.mount_text(
            l_box,
            "Left Pane (Drag Sash ->)",
            TextRole::Label,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        let r_box = ContentBox::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(px(8.0))),
            )
            .mount(&mut ctx, right);
        ctx.mount_text(
            r_box,
            "Right Pane (Exact flex_basis 0)",
            TextRole::Label,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        (sl_host, sash, badge_txt, sub_txt)
    };

    app.step_window(win, 16.0).expect("before frame");
    let before = app.readback(win).expect("readback before");
    ui_core::headless::save_snapshot_png(
        &before,
        "../../target/ui_kit_snapshots/drag_before_125dpi.png",
    )
    .expect("save before png");

    let sl_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(slider_host)
        .unwrap()
        .world_rect;
    let sl_y = sl_rect.origin.y.value() + sl_rect.size.height.value() * 0.5;
    let sl_start = sl_rect.origin.x.value() + 6.0 + 248.0 * 0.25;
    let sl_end = sl_rect.origin.x.value() + 6.0 + 248.0 * 0.78;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sl_start), px(sl_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sl_end), px(sl_y)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sl_end), px(sl_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        w.texts.set_plain(badge_text, "78%");
        w.tree.mark_dirty(
            badge_text,
            ui_core::tree::dirty::DirtyFlags::LAYOUT | ui_core::tree::dirty::DirtyFlags::PAINT,
        );
        w.mark_scene_dirty();
    }

    let sash_rect = app
        .window(win)
        .unwrap()
        .tree
        .geometry(sash_node)
        .unwrap()
        .world_rect;
    let sash_cx = sash_rect.origin.x.value() + sash_rect.size.width.value() * 0.5;
    let sash_cy = sash_rect.origin.y.value() + sash_rect.size.height.value() * 0.5;
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sash_cx), px(sash_cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sash_cx + 130.0), px(sash_cy)),
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = app.window_mut(win).unwrap();
        w.texts.set_plain(sub_text, "Ratio 70% / 30%");
        w.tree.mark_dirty(
            sub_text,
            ui_core::tree::dirty::DirtyFlags::LAYOUT | ui_core::tree::dirty::DirtyFlags::PAINT,
        );
        w.mark_scene_dirty();
    }
    app.step_window(win, 120.0)
        .expect("during split drag frame");
    let after = app.readback(win).expect("readback after");
    ui_core::headless::save_snapshot_png(
        &after,
        "../../target/ui_kit_snapshots/drag_after_125dpi.png",
    )
    .expect("save after png");

    let diff = before.diff(&after, 6).expect("diff");
    assert!(
        diff.differing_pixels > 400,
        "dragging slider and split pane must visibly transform GPU frame, diff={diff:?}"
    );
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

    let (trigger, status_text, scroll_handle, scrolled_trigger) = {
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
        PanelHeader::new("Select Dropdown Verification")
            .subtitle("Zero Trigger Scale · In-Place 110ms Exit · Scroll-Aware Anchor")
            .mount(&mut ctx, panel);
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
        let scroll_handle = ScrollArea::new()
            .axes(ui_core::tree::ScrollAxes::Vertical)
            .mount_with_handle(&mut ctx, scroll_host, None);
        let scroll_inner = ctx.mount_box(
            scroll_handle.viewport,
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

        (trigger, status_text, scroll_handle, scrolled_trigger)
    };

    app.step_window(win, 16.0).expect("initial");
    let before = app.readback(win).expect("before");
    ui_core::headless::save_snapshot_png(
        &before,
        "../../target/ui_kit_snapshots/select_before_125dpi.png",
    )
    .expect("save select_before");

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
        .top()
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

    let open_img = app.readback(win).expect("open readback");
    ui_core::headless::save_snapshot_png(
        &open_img,
        "../../target/ui_kit_snapshots/select_open_125dpi.png",
    )
    .expect("save select_open");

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
            ui_core::tree::dirty::DirtyFlags::LAYOUT | ui_core::tree::dirty::DirtyFlags::PAINT,
        );
        let root = w.tree.root();
        w.tree
            .mark_dirty(root, ui_core::tree::dirty::DirtyFlags::LAYOUT);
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

    let mid_exit_img = app.readback(win).expect("mid-exit readback");
    ui_core::headless::save_snapshot_png(
        &mid_exit_img,
        "../../target/ui_kit_snapshots/select_mid_exit_125dpi.png",
    )
    .expect("save select_mid_exit");

    app.step_window(win, 120.0).expect("exit complete");
    assert!(
        !app.window(win).unwrap().tree.is_alive(popup_node),
        "popup must be removed after exit animation finishes"
    );
    assert!(app.window(win).unwrap().interaction.popups.is_empty());

    let vp_pt = center_of(&app, win, scroll_handle.viewport);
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
        .top()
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
