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
