use std::sync::Arc;

use data_core::{
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState},
};
use jiff::Timestamp;
use kytrix::{
    app::shell::WORKSPACE_INSET_X_PX,
    chrome::{
        statusbar::STATUSBAR_INSET_X_PX, titlebar::TITLEBAR_HEIGHT,
        workspace_popover::WORKSPACE_POPOVER_WIDTH,
    },
    settings::search::SettingsPageId,
};
use smol_str::SmolStr;
use ui::{
    app::LocalLayer,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::dump_dom_nodes,
    math::{LogicalPoint, px},
    style::Cursor,
    tree::NodeId,
};

use crate::harness::{TestHarness, find_node_by_a11y_label};

#[test]
fn workspace_popover_anchor_crud_escape_and_mutual_exclusion() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.workspace_popover().active_card_node().is_none());

    let trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    let trigger_rect = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_geometry(trigger)
        .expect("trigger geom")
        .world_rect;

    h.click_node(trigger);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Opening workspace popover must launch enter animation"
    );
    h.step_ms(160.0);

    let card0 = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("popover card");
    {
        let win = h.headless.window(h.win_id).expect("win");
        let card_rect = win.node_geometry(card0).expect("card geom").world_rect;
        assert!(
            (card_rect.origin.x.0 - trigger_rect.origin.x.0).abs() < 1.5,
            "workspace popover must align with top workspace pill: card={card_rect:?}, trigger={trigger_rect:?}"
        );
        assert!(
            card_rect.origin.y.0 >= trigger_rect.origin.y.0 + trigger_rect.size.height.0 + 3.0,
            "workspace popover must sit below trigger: {card_rect:?}, trigger={trigger_rect:?}"
        );
        assert!(
            (card_rect.size.width.0 - WORKSPACE_POPOVER_WIDTH).abs() < 1.0,
            "unexpected popover width: {card_rect:?}"
        );
        let mut stack = vec![card0];
        let mut saw_rename_pencil = false;
        while let Some(node) = stack.pop() {
            if win.a11y_label(node) == Some("Rename") {
                saw_rename_pencil = win.children(node).iter().any(|&ch| {
                    win.image_content(ch).is_some_and(|img| {
                        img.resource_id == ui::kit::icon::IconName::PencilSimpleLine.resource_id()
                    })
                });
                break;
            }
            for ch in win.children(node) {
                stack.push(ch);
            }
        }
        assert!(
            saw_rename_pencil,
            "workspace popover rename button must use PencilSimpleLine icon"
        );
    }

    let texts = h.collect_subtree_texts(card0);
    for (_, text) in &texts {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("settings")
                && !lower.contains("sign in")
                && !lower.contains("account")
                && !lower.contains("pin"),
            "workspace popover must only contain workspace controls, found: {text}"
        );
    }

    h.shell.workspace_popover_mut().begin_add();
    h.step_ms(16.0);
    let text_node0 = h
        .shell
        .workspace_popover()
        .form_text_node()
        .expect("add input");
    assert_eq!(h.shell.workspace_popover().active_card_node(), Some(card0));

    h.step_ms(16.0);
    assert_eq!(h.shell.workspace_popover().active_card_node(), Some(card0));
    assert_eq!(
        h.shell.workspace_popover().form_text_node(),
        Some(text_node0)
    );

    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().form_error().is_some());
    assert!(h.shell.workspace_popover().is_open());
    assert_eq!(h.shell.manager().entries().len(), 1);

    h.type_text("Workspace 1");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().form_error().is_some());
    assert_eq!(h.shell.manager().entries().len(), 1);

    h.shell.workspace_popover_mut().begin_add();
    h.step_ms(16.0);
    h.type_text("Macro Desk");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().entries().len(), 2);
    let ws1_id = h.shell.manager().entries()[0].id.clone();
    let ws2_id = h.shell.manager().entries()[1].id.clone();
    assert_eq!(h.shell.manager().active_id(), &ws2_id);
    assert!(
        !h.shell.workspace_popover().is_open(),
        "Adding a workspace must auto-close the dropdown"
    );
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Closing workspace popover must run exit animation"
    );
    h.step_ms(160.0);

    h.shell
        .workspace_popover_mut()
        .begin_rename(ws2_id.clone(), "Macro Desk");
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.shell.workspace_popover().has_active_form());

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(!h.key_down(KeyCode::Digit1, primary));
    assert_eq!(h.shell.manager().active_id(), &ws2_id);

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "First Escape with active form must only cancel the form"
    );

    h.shell
        .workspace_popover_mut()
        .begin_rename(ws2_id.clone(), "Macro Desk");
    h.step_ms(16.0);
    h.type_text(" Pro");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert_eq!(
        h.shell.manager().entries()[1].name.as_str(),
        "Macro Desk Pro"
    );
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "Renaming a workspace must keep the dropdown open"
    );

    let card_for_switch = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("card");
    let ws1_text_node = h
        .collect_subtree_texts(card_for_switch)
        .into_iter()
        .find(|(_, t)| t.as_str() == "Workspace 1")
        .map(|(n, _)| n)
        .expect("ws1 row text");
    h.click_node(ws1_text_node);
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(
        !h.shell.workspace_popover().is_open(),
        "Switching workspace must auto-close the dropdown"
    );
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().begin_delete_confirm(ws2_id);
    h.step_ms(16.0);
    let card_for_del = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("card");
    let del_btn_node = h
        .collect_subtree_texts(card_for_del)
        .into_iter()
        .find(|(_, t)| t.as_str() == "Delete")
        .map(|(n, _)| n)
        .expect("delete confirm button");
    h.click_node(del_btn_node);
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().entries().len(), 1);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "Deleting a workspace must keep the dropdown open"
    );

    h.shell.workspace_popover_mut().begin_delete_confirm(ws1_id);
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().has_active_form());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.click_point(LogicalPoint::new(px(900.0), px(500.0)));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.key_down(KeyCode::Comma, primary));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.settings_modal().is_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.statusbar().sessions_popover_open());
}

#[test]
fn shell_overlays_animate_enter_and_deferred_exit_cleanly() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.step_ms(16.0);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Opening Settings modal must launch GPU enter animations"
    );
    h.step_ms(160.0);

    h.shell.settings_modal_mut().close();
    h.step_ms(30.0);
    assert!(!h.shell.settings_modal().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Closing Settings modal must run 110ms exit animation before removal"
    );
    h.step_ms(140.0);

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations()
    );
    h.step_ms(160.0);

    h.shell.statusbar_mut().close_popovers();
    h.step_ms(30.0);
    assert!(!h.shell.statusbar().sessions_popover_open());
    h.step_ms(140.0);
}

#[test]
fn titlebar_and_popovers_survive_clock_ticks_ws_updates_and_cross_second_clicks() {
    let t0: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, t0);

    let ws_trigger0 = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    let venues_trigger0 = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    let settings_btn0 = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    let min_btn0 = h
        .shell
        .titlebar()
        .minimize_button_node()
        .expect("minimize button");
    let max_btn0 = h
        .shell
        .titlebar()
        .maximize_button_node()
        .expect("maximize button");
    let close_btn0 = h
        .shell
        .titlebar()
        .close_button_node()
        .expect("close button");
    let sb_left_children0: Vec<NodeId> = h
        .headless
        .window(h.win_id)
        .expect("win")
        .children(h.shell.statusbar().left_slot_node())
        .to_vec();
    assert_eq!(sb_left_children0.len(), 3);

    let send_ws = |h: &TestHarness, rtt_ms: u32| {
        let updated_at = UnixMillis::new(1_784_125_800_000 + i64::from(rtt_ms) * 1000).expect("ts");
        let _ = h.market_ws_tx.send(Arc::from(vec![WsConnectionMetrics {
            id: SmolStr::new_static("binance:spot"),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BIN"),
            scope: SmolStr::new_static("spot"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(rtt_ms),
            updated_at,
        }]));
        let _ = h.kytrix_ws_tx.send(Some(WsConnectionMetrics {
            id: SmolStr::new_static("kytrix:ws"),
            label: SmolStr::new_static("Kytrix"),
            short_label: SmolStr::new_static("KYX"),
            scope: SmolStr::new_static("api"),
            state: WsConnectionState::Connected,
            rtt_ms: Some(rtt_ms + 5),
            updated_at,
        }));
    };

    for (sec, rtt) in [(1, 18), (2, 24), (3, 30)] {
        let ts: Timestamp = format!("2026-07-15T14:30:0{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, rtt);
        h.step_ms(16.0);
        assert_eq!(
            h.shell.titlebar().workspace_trigger_node(),
            Some(ws_trigger0)
        );
        assert_eq!(
            h.shell.titlebar().venues_trigger_node(),
            Some(venues_trigger0)
        );
        assert_eq!(
            h.shell.titlebar().settings_button_node(),
            Some(settings_btn0)
        );
        assert_eq!(h.shell.titlebar().minimize_button_node(), Some(min_btn0));
        assert_eq!(h.shell.titlebar().maximize_button_node(), Some(max_btn0));
        assert_eq!(h.shell.titlebar().close_button_node(), Some(close_btn0));
        assert_eq!(
            h.headless
                .window(h.win_id)
                .expect("win")
                .children(h.shell.statusbar().left_slot_node()),
            sb_left_children0.as_slice()
        );
    }

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    let sb_card0 = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("sessions card");
    let utc_node0 = h
        .shell
        .statusbar()
        .sessions_utc_node()
        .expect("sessions utc");
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .text_content(utc_node0)
            .expect("utc text")
            .text
            .as_str(),
        "UTC 14:30:03"
    );

    h.set_clock("2026-07-15T14:30:04Z".parse().expect("ts"));
    send_ws(&h, 33);
    h.step_ms(16.0);
    h.set_clock("2026-07-15T14:30:05Z".parse().expect("ts"));
    h.step_ms(16.0);
    assert_eq!(h.shell.statusbar().active_card_node(), Some(sb_card0));
    assert_eq!(h.shell.statusbar().sessions_utc_node(), Some(utc_node0));
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .text_content(utc_node0)
            .expect("utc text")
            .text
            .as_str(),
        "UTC 14:30:05"
    );
    h.shell.statusbar_mut().close_popovers();
    h.step_ms(180.0);

    let ws_pt = h.node_center(ws_trigger0);
    h.move_pointer(ws_pt);
    h.pointer_down(ws_pt);
    h.set_clock("2026-07-15T14:30:06Z".parse().expect("ts"));
    send_ws(&h, 40);
    h.step_ms(16.0);
    h.pointer_up(ws_pt);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.workspace_popover().is_open());

    let venues_trigger = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    let venues_pt = h.node_center(venues_trigger);
    h.move_pointer(venues_pt);
    h.pointer_down(venues_pt);
    h.set_clock("2026-07-15T14:30:07Z".parse().expect("ts"));
    send_ws(&h, 45);
    h.step_ms(16.0);
    h.pointer_up(venues_pt);
    h.step_ms(16.0);
    assert!(h.shell.venues_popover().is_open());

    let v_card0 = h
        .shell
        .venues_popover()
        .active_card_node()
        .expect("venues card");
    for sec in [8, 9] {
        let ts: Timestamp = format!("2026-07-15T14:30:0{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, 50 + sec);
        h.step_ms(16.0);
        assert_eq!(h.shell.venues_popover().active_card_node(), Some(v_card0));
    }
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.venues_popover().is_open());

    let settings_btn = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    let settings_pt = h.node_center(settings_btn);
    h.move_pointer(settings_pt);
    h.step_ms(16.0);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(settings_btn)
    );
    for sec in 10..15 {
        let ts: Timestamp = format!("2026-07-15T14:30:{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, 60 + sec);
        h.step_ms(16.0);
        assert_eq!(
            h.shell.titlebar().settings_button_node(),
            Some(settings_btn)
        );
        assert!(
            h.headless
                .window(h.win_id)
                .expect("win")
                .is_hovered(settings_btn)
        );
    }
}

#[test]
fn shell_sash_drag_keeps_resize_cursor_across_leave_and_key_events() {
    let mut h = TestHarness::build(false, None, "2026-06-15T12:00:00Z".parse().expect("ts"));
    h.step_ms(16.0);

    assert_eq!(WORKSPACE_INSET_X_PX, 4.0);
    assert_eq!(STATUSBAR_INSET_X_PX, 4.0);

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop1 = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu 1");
    let horiz_item = h.headless.window(h.win_id).expect("win").children(pop1)[0];
    h.click_node(horiz_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }

    let split_btn_2 = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome 2")
        .split_button;
    h.click_node(split_btn_2);
    h.step_ms(16.0);
    let pop2 = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu 2");
    let vert_item = h.headless.window(h.win_id).expect("win").children(pop2)[2];
    h.click_node(vert_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }

    let splits = h.shell.manager().stage().tree().split_ids();
    assert_eq!(splits.len(), 2);

    for split_id in splits {
        let orientation = h
            .shell
            .manager()
            .stage()
            .tree()
            .orientation(split_id)
            .expect("orientation");
        let expected_cursor = match orientation {
            widget::persistence::SplitOrientation::Horizontal => Cursor::ResizeEw,
            widget::persistence::SplitOrientation::Vertical => Cursor::ResizeNs,
        };
        let sash = h
            .shell
            .manager()
            .stage()
            .sash_node(split_id)
            .expect("sash node");
        let center = h.node_center(sash);
        let before_ratio = h
            .shell
            .manager()
            .stage()
            .tree()
            .ratio(split_id)
            .expect("ratio");

        h.move_pointer(center);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.pointer_down(center);
        assert_eq!(h.shell.current_cursor(), expected_cursor);
        assert_eq!(
            h.headless.window(h.win_id).expect("win").pointer_capture(),
            Some(sash)
        );
        h.step_ms(16.0);

        let drag_pt = match orientation {
            widget::persistence::SplitOrientation::Horizontal => {
                LogicalPoint::new(px(center.x.0 - 110.0), px(center.y.0 + 35.0))
            }
            widget::persistence::SplitOrientation::Vertical => {
                LogicalPoint::new(px(center.x.0 + 35.0), px(center.y.0 - 110.0))
            }
        };
        h.move_pointer(drag_pt);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            let _ = h
                .shell
                .handle_input(win, reactive, &InputKind::PointerLeave);
        }
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.key_down(KeyCode::ShiftLeft, Modifiers::SHIFT);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.step_ms(16.0);
        let after_ratio = h
            .shell
            .manager()
            .stage()
            .tree()
            .ratio(split_id)
            .expect("ratio");
        assert_ne!(after_ratio, before_ratio);

        let release_pt = h.node_center(h.shell.titlebar().drag_nodes()[0]);
        h.pointer_up(release_pt);
        assert_eq!(h.shell.current_cursor(), Cursor::Default);
        assert_eq!(
            h.headless.window(h.win_id).expect("win").pointer_capture(),
            None
        );
        h.step_ms(16.0);
    }
}

#[test]
fn overlays_first_open_multiframe_hitboxes_align_without_prior_click() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let settings_btn = h
        .shell
        .titlebar()
        .settings_button_node()
        .expect("settings button");
    h.click_node(settings_btn);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());

    let (close_btn, close_rect) = {
        let modal = h
            .shell
            .settings_modal()
            .active_modal_node()
            .expect("settings modal");
        let win = h.headless.window(h.win_id).expect("win");
        let btn = find_node_by_a11y_label(win, modal, "Close modal").expect("settings close btn");
        let rect = win.node_rect(btn).expect("close rect");
        (btn, rect)
    };
    let close_upper_right = LogicalPoint::new(
        px(close_rect.origin.x.0 + close_rect.size.width.0 - 2.0),
        px(close_rect.origin.y.0 + 2.0),
    );
    h.move_pointer(close_upper_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(close_btn),
        "settings close button upper-right must hover immediately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.click_point(close_upper_right);
    h.step_ms(180.0);
    assert!(!h.shell.settings_modal().is_open());

    let ws_trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    h.click_node(ws_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.workspace_popover().is_open());

    let (add_btn, add_rect) = {
        let card = h
            .shell
            .workspace_popover()
            .active_card_node()
            .expect("workspace card");
        let add_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.workspace.add");
        let win = h.headless.window(h.win_id).expect("win");
        let btn =
            find_node_by_a11y_label(win, card, add_label.as_str()).expect("workspace add btn");
        let rect = win.node_rect(btn).expect("add rect");
        (btn, rect)
    };
    let add_bottom_right = LogicalPoint::new(
        px(add_rect.origin.x.0 + add_rect.size.width.0 - 2.0),
        px(add_rect.origin.y.0 + add_rect.size.height.0 - 2.0),
    );
    h.move_pointer(add_bottom_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(add_btn),
        "workspace popover add button must hover accurately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.click_point(add_bottom_right);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().has_active_form());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(16.0);
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.workspace_popover().is_open());

    let venues_trigger = h
        .shell
        .titlebar()
        .venues_trigger_node()
        .expect("venues trigger");
    h.click_node(venues_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.venues_popover().is_open());

    let (load_btn, load_rect) = {
        let card = h
            .shell
            .venues_popover()
            .active_card_node()
            .expect("venues card");
        let load_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.venues.load");
        let win = h.headless.window(h.win_id).expect("win");
        let active_venues_trigger = h
            .shell
            .titlebar()
            .venues_trigger_node()
            .expect("venues trigger");
        let trigger_rect = win
            .node_geometry(active_venues_trigger)
            .expect("venues trigger geom")
            .world_rect;
        let card_rect = win
            .node_geometry(card)
            .expect("venues card geom")
            .world_rect;
        let win_cx = win.viewport().width.0 * 0.5;
        let trigger_cx = trigger_rect.origin.x.0 + trigger_rect.size.width.0 * 0.5;
        let card_cx = card_rect.origin.x.0 + card_rect.size.width.0 * 0.5;
        assert!(
            (trigger_cx - win_cx).abs() <= 0.5 && (trigger_cx - card_cx).abs() <= 0.5,
            "venues trigger must align horizontally with window and popover center: trigger={trigger_cx}, card={card_cx}, win={win_cx}"
        );
        let btn = find_node_by_a11y_label(win, card, load_label.as_str()).expect("venue load btn");
        let rect = win.node_rect(btn).expect("load rect");
        (btn, rect)
    };
    let load_bottom_right = LogicalPoint::new(
        px(load_rect.origin.x.0 + load_rect.size.width.0 - 2.0),
        px(load_rect.origin.y.0 + load_rect.size.height.0 - 2.0),
    );
    h.move_pointer(load_bottom_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(load_btn),
        "venues popover load button must hover accurately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.venues_popover().is_open());

    h.shell.statusbar_mut().toggle_ws_popover();
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().ws_popover_open());
    let (ws_card, ws_rect) = {
        let card = h
            .shell
            .statusbar()
            .active_card_node()
            .expect("ws popover card");
        let win = h.headless.window(h.win_id).expect("win");
        let rect = win.node_rect(card).expect("ws card rect");
        (card, rect)
    };
    let ws_top_left = LogicalPoint::new(px(ws_rect.origin.x.0 + 4.0), px(ws_rect.origin.y.0 + 4.0));
    let ws_hit = h
        .headless
        .window(h.win_id)
        .expect("win")
        .hit_test(ws_top_left)
        .expect("ws top-left hit");
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_same_or_ancestor(ws_card, ws_hit),
        "status bar ws popover top-left edge must hit card accurately after enter animation settles"
    );
}

#[test]
fn shell_pane_drag_overhangs_titlebar_statusbar_and_handles_global_escape_and_blur() {
    let mut h = TestHarness::build(false, None, Timestamp::from_second(1_760_000_000).unwrap());
    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("first pane chrome")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split dropdown");
    let keep_left_item = h.headless.window(h.win_id).expect("win").children(pop)[0];
    h.click_node(keep_left_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }
    let panes = h.shell.manager().stage().pane_ids();
    assert_eq!(panes.len(), 2);

    let left_pane = panes[0].clone();
    let left_nodes = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&left_pane)
        .expect("left pane chrome");
    let (grab, middle_header) = {
        let win = h.headless.window(h.win_id).expect("win");
        let handle_rect = win.node_rect(left_nodes.drag_handle).expect("handle rect");
        let slot_rect = win.node_rect(left_nodes.header_slot).expect("slot rect");
        if let Some(max_btn) = h.shell.titlebar().maximize_button_node() {
            let max_icon = win.children(max_btn)[0];
            assert_eq!(
                win.image_content(max_icon).expect("tb max").resource_id,
                ui::kit::icon::IconName::Maximize.resource_id()
            );
        }
        (handle_rect.center(), slot_rect.center())
    };
    let ws_slot = h.shell.workspace_slot_node();
    let ws_z = |h: &TestHarness| -> i32 {
        dump_dom_nodes(h.headless.window(h.win_id).expect("win"))
            .into_iter()
            .find(|n| n.id == ws_slot)
            .map_or(0, |n| n.z_index)
    };
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);

    h.move_pointer(middle_header);
    assert_ne!(h.shell.current_cursor(), Cursor::Grab);
    h.pointer_down(middle_header);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(
        px(middle_header.x.0 + 120.0),
        px(middle_header.y.0 + 60.0),
    ));
    h.step_ms(16.0);
    assert!(!h.shell.manager().is_drag_visual_active());
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win_id).expect("win");
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerUp {
                position: middle_header,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }
    h.step_ms(16.0);

    let titlebar_before = h.headless.readback(h.win_id).expect("before shot");

    h.move_pointer(grab);
    assert_eq!(h.shell.current_cursor(), Cursor::Grab);
    h.pointer_down(grab);
    assert_eq!(h.shell.current_cursor(), Cursor::Grabbing);
    h.step_ms(16.0);
    let over_titlebar = LogicalPoint::new(px(grab.x.0 + 180.0), px(10.0));
    h.move_pointer(over_titlebar);
    let anim_after_lift = h.step_ms(16.0);
    assert!(anim_after_lift);
    assert_eq!(ws_z(&h), LocalLayer::Overlay as i32);
    assert_eq!(h.shell.current_cursor(), Cursor::Grabbing);

    for _ in 0..20 {
        h.step_ms(16.6);
    }
    let titlebar_during = h.headless.readback(h.win_id).expect("during shot");
    let top_diff = titlebar_before
        .region_stats(
            (over_titlebar.x.0 as u32).saturating_sub(20),
            4,
            120,
            (TITLEBAR_HEIGHT as u32).saturating_sub(8),
            [0, 0, 0, 0],
            0,
        )
        .mean_rgba;
    let during_stats = titlebar_during
        .region_stats(
            (over_titlebar.x.0 as u32).saturating_sub(20),
            4,
            120,
            (TITLEBAR_HEIGHT as u32).saturating_sub(8),
            [0, 0, 0, 0],
            0,
        )
        .mean_rgba;
    let delta = (top_diff[0] - during_stats[0]).abs()
        + (top_diff[1] - during_stats[1]).abs()
        + (top_diff[2] - during_stats[2]).abs();
    assert!(
        delta > 3.0,
        "floating 1:1 pane dragged over titlebar must visibly paint above titlebar (delta={delta})"
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    let mut settled = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);
    assert!(!h.shell.manager().is_drag_visual_active());

    h.pointer_down(grab);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(px(grab.x.0 + 160.0), px(845.0)));
    h.step_ms(16.0);
    assert_eq!(ws_z(&h), LocalLayer::Overlay as i32);
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win_id).expect("win");
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowFocusChanged { focused: false },
        );
    }
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);
    assert!(!h.shell.manager().is_drag_visual_active());
}

#[test]
fn shell_tick_frame_drives_pane_add_and_close_lifecycle_animations() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.step_ms(16.0);

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome nodes")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu");
    let keep_left_item = h.headless.window(h.win_id).expect("win").children(pop)[0];
    h.click_node(keep_left_item);
    let animating_after_split = h.step_ms(16.0);
    assert!(animating_after_split);
    assert_eq!(h.shell.manager().stage().pane_count(), 2);

    let mut settled_split = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled_split = true;
            break;
        }
    }
    assert!(settled_split);
    assert!(!h.shell.manager().lifecycle_state().is_animating);

    let panes = h.shell.manager().stage().pane_ids();
    assert_eq!(panes.len(), 2);
    let second_pane = panes[1].clone();
    let close_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&second_pane)
        .expect("close btn")
        .close_button;
    h.click_node(close_btn);
    let animating_after_close = h.step_ms(16.0);
    assert!(animating_after_close);
    assert_eq!(h.shell.manager().stage().pane_count(), 1);
    assert_eq!(
        h.shell.manager().stage().pane_ids(),
        vec![first_pane.clone()]
    );

    let mut settled_close = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled_close = true;
            break;
        }
    }
    assert!(settled_close);
    assert!(!h.shell.manager().lifecycle_state().is_animating);
    assert_eq!(h.shell.manager().stage().pane_count(), 1);
    assert_eq!(h.shell.manager().stage().pane_ids(), vec![first_pane]);
}
