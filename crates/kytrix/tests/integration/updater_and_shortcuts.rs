use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use data_core::{
    download::{DownloadManager, ReleaseFormat, ReleaseManifest, ReleasePlatformAsset},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use jiff::Timestamp;
use kytrix::{
    app::shell::ShellHostCommand,
    updater::controller::{UpdaterPhase, current_platform_key},
};
use semver::Version;
use smol_str::SmolStr;
use ui::{
    controls::scrollbar::{EDGE_INSET_PX, THUMB_REST_THICKNESS_PX},
    event::{KeyCode, Modifiers},
    math::{LogicalPoint, px},
};
use url::Url;
use widget::headless::assertions::dom_nodes;

use crate::harness::{TestHarness, is_descendant};

#[test]
fn shell_three_zone_mount_recovery_and_shortcuts() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build_with_workspaces(true, None, fixed, Some(2));

    assert!(h.shell.has_recovery_alert());
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.has_recovery_alert());

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };

    assert!(!h.shell.settings_modal().is_open());
    assert!(h.key_down(KeyCode::Comma, primary));
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.settings_modal().is_open());

    assert_eq!(h.shell.manager().entries().len(), 2);
    let ws1_id = h.shell.manager().entries()[0].id.clone();
    let ws2_id = h.shell.manager().entries()[1].id.clone();
    assert_eq!(h.shell.manager().active_id(), &ws1_id);

    assert!(h.key_down(KeyCode::Digit2, primary));
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws2_id);

    assert!(h.key_down(KeyCode::Digit1, primary));
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);

    h.shell.shutdown();
    assert!(h.shell.services().workspaces_path.exists());
}

#[test]
fn updater_lifecycle_and_statusbar_ws_telemetry() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.1.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        SmolStr::new_static("en"),
        "Improved Obsidian Quartz rendering and low-latency feeds.".to_owned(),
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 1, 0),
        notes,
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);

    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });
    assert!(h.shell.services().updater.phase().shows_titlebar_badge());

    h.shell.updater_dialog_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.updater_dialog().is_open());

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 500_000, 1_000_000, 18.4);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(50),
                ..
            }
        )
    });

    h.shell.services().updater.pause_download();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading { paused: true, .. }
        )
    });

    h.shell.services().updater.resume_download();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading { paused: false, .. }
        )
    });

    h.downloads.complete(task_id);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::ReadyToInstall { .. }
        )
    });

    h.shell.services().updater.install_ready();
    h.wait_until(Duration::from_secs(3), |h| {
        h.installer.installed.load(Ordering::Acquire) && h.shell.services().updater.quit_requested()
    });
    h.step_ms(16.0);
    let cmds = h.shell.drain_host_commands();
    assert!(cmds.contains(&ShellHostCommand::CloseWindow));
    h.shell.updater_dialog_mut().close();
    h.step_ms(16.0);
    assert!(!h.shell.updater_dialog().is_open());

    let updated_at = UnixMillis::new(1_784_125_800_000).expect("ts");
    let _ = h.market_ws_tx.send(Arc::from(vec![
        WsConnectionMetrics {
            id: SmolStr::new_static("binance:spot"),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BIN"),
            scope: SmolStr::new_static("spot"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Connected,
            rtt_ms: Some(24),
            updated_at,
        },
        WsConnectionMetrics {
            id: SmolStr::new_static("okx:swap"),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
            scope: SmolStr::new_static("swap"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Connected,
            rtt_ms: Some(92),
            updated_at,
        },
        WsConnectionMetrics {
            id: SmolStr::new_static("longbridge"),
            label: SmolStr::new_static("Longbridge"),
            short_label: SmolStr::new_static("LB"),
            scope: SmolStr::new_static("quote"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Reconnecting,
            rtt_ms: Some(185),
            updated_at,
        },
    ]));
    let _ = h.kytrix_ws_tx.send(Some(WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:cloud"),
        label: SmolStr::new_static("Kytrix"),
        short_label: SmolStr::new_static("KX"),
        scope: SmolStr::new_static("cloud"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(18),
        updated_at,
    }));
    h.step_ms(16.0);

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());

    h.shell.statusbar_mut().toggle_ws_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().ws_popover_open());
    assert!(!h.shell.statusbar().sessions_popover_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.statusbar().ws_popover_open());
}

#[test]
fn updater_dialog_blocks_escape_during_downloading_and_ready_to_install() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.1.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        SmolStr::new_static("en"),
        "Release notes for escape guard verification.".to_owned(),
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 1, 0),
        notes,
        pub_date: Some(SmolStr::new_static("2026-07-15")),
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest.clone()), fixed);

    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });

    h.shell.updater_dialog_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.updater_dialog().is_open());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.updater_dialog().is_open());
    h.step_ms(180.0);

    h.shell.updater_dialog_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.updater_dialog().is_open());

    h.shell.services().updater.start_download(manifest);
    h.wait_until(Duration::from_secs(3), |h| !h.downloads.tasks().is_empty());
    let task_id = h.downloads.tasks()[0].id;
    h.downloads.set_progress(task_id, 500_000, 1_000_000, 18.4);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Downloading {
                percent: Some(50),
                ..
            }
        )
    });
    h.step_ms(16.0);

    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(180.0);
    assert!(
        h.shell.updater_dialog().is_open(),
        "Esc must not close UpdaterDialog during Downloading"
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );

    h.downloads.complete(task_id);
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::ReadyToInstall { .. }
        )
    });
    h.step_ms(16.0);

    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(180.0);
    assert!(
        h.shell.updater_dialog().is_open(),
        "Esc must not close UpdaterDialog during ReadyToInstall"
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
}

#[test]
fn updater_dialog_overlay_scrollbar_and_symmetric_gutter() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut notes_text = String::from("# Release v9.9.9\n\n");
    for idx in 1..=60 {
        notes_text.push_str(&format!(
            "- Release note item #{idx} with detailed changelog text\n"
        ));
    }
    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://example.com/kytrix-installer.exe").expect("url"),
            format: ReleaseFormat::Nsis,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(SmolStr::new_static("en"), notes_text.clone());
    notes.insert(SmolStr::new_static("zh-CN"), notes_text);
    let manifest = ReleaseManifest {
        version: Version::new(9, 9, 9),
        notes,
        pub_date: None,
        platforms,
    };

    let mut h = TestHarness::build(false, Some(manifest), fixed);
    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(2), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });
    h.shell.updater_dialog_mut().open();
    for _ in 0..14 {
        h.step_ms(16.0);
    }

    let modal_node = h
        .shell
        .updater_dialog()
        .mounted_modal()
        .expect("updater modal");

    let (vp_node, hit_node, outer_rect) = {
        let win = h.headless.window(h.win_id).expect("win");
        let sv = dom_nodes(win)
            .into_iter()
            .find(|n| {
                is_descendant(win, n.id, modal_node)
                    && n.a11y_role == Some(accesskit::Role::ScrollView)
            })
            .expect("updater ScrollView")
            .id;
        let outer = win.parent(sv).expect("ScrollArea outer");
        let outer_children = win.children(outer);
        assert!(outer_children.len() >= 3);
        let thumb = outer_children[1];
        let hit = outer_children[2];

        let outer_r = win.node_screen_rect(outer);
        let vp_r = win.node_screen_rect(sv);
        let notes_content = win.children(sv)[0];
        let notes_r = win.node_screen_rect(notes_content);

        let left_pad = notes_r.origin.x.0 - vp_r.origin.x.0;
        let right_pad =
            (vp_r.origin.x.0 + vp_r.size.width.0) - (notes_r.origin.x.0 + notes_r.size.width.0);
        assert!(
            (left_pad - right_pad).abs() < 0.5 && left_pad.abs() < 0.5,
            "updater notes_content must have zero asymmetric right gutter: left={left_pad}, right={right_pad}"
        );

        let thumb_r = win
            .node_motion(thumb)
            .rect_override()
            .expect("updater scrollbar thumb rect");
        assert!(
            (thumb_r[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "updater rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            thumb_r[2]
        );
        assert!(
            ((thumb_r[0] + thumb_r[2])
                - (outer_r.origin.x.0 + outer_r.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5
        );
        (sv, hit, outer_r)
    };

    let hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(hit_node)
            .rect_override()
            .expect("updater hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(hit_center);
    h.pointer_down(hit_center);
    let drag_end = LogicalPoint::new(
        hit_center.x,
        px(outer_rect.origin.y.0 + outer_rect.size.height.0),
    );
    h.move_pointer(drag_end);
    h.pointer_up(drag_end);
    h.step_ms(16.0);
    let scroll_y = h
        .headless
        .window(h.win_id)
        .expect("win")
        .scroll_offset(vp_node)
        .y
        .0;
    assert!(
        scroll_y > 10.0,
        "updater scrollbar thumb drag must scroll release notes viewport, got y={scroll_y}"
    );
}
