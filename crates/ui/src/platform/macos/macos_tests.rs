use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use accesskit::{Action, ActionHandler, ActionRequest, NodeId as AkNodeId, TreeId};
use objc2::{
    AnyThread, msg_send,
    rc::{Retained, Weak},
    runtime::AnyObject,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSButton, NSEvent,
    NSEventModifierFlags, NSEventPhase, NSEventType, NSImage, NSUnderlineColorAttributeName,
    NSUnderlineStyle, NSUnderlineStyleAttributeName, NSView, NSWindowButton,
};
use objc2_core_foundation::{CFNumber, CFRetained, CFRunLoop, CFRunLoopRunResult, CFType};
use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
use objc2_foundation::{
    MainThreadMarker, NSAttributedString, NSDictionary, NSNotFound, NSNumber, NSPoint, NSRange,
    NSRect, NSSize, NSString, NSUserDefaults, ns_string,
};
use objc2_quartz_core::CAMetalLayer;
use parley::FontContext;
use smallvec::SmallVec;

use crate::{
    app::{App, Window},
    error::{EngineError, PlatformError, RenderError},
    event::{
        Appearance, EditorImeSnapshot, ImeClauseKind, ImeEvent, InputKind, KeyCode, Modifiers,
        PointerButton, ScrollPhase,
    },
    headless::HostIsolationGuard,
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        macos::{
            a11y::{
                MacOsA11yAdapter, QueuedActionHandler, raise_events, retain_autoreleased_array,
                retain_autoreleased_object, to_accesskit_point,
            },
            chrome::{
                MACOS_TITLEBAR_HEIGHT, MACOS_TRAFFIC_LIGHT_INSET_LEFT, TitlebarAncestorMetrics,
                TitlebarDoubleClickAction, TrafficLightButtonMetrics, TrafficLightLayoutPlan,
                apply_traffic_light_plan, canvas_background_rgb, collect_titlebar_ancestors,
                compute_centered_delta_x, compute_centered_origin_y,
                compute_traffic_light_inset_for_span, compute_traffic_light_inset_left,
                flip_cocoa_y, flip_rect_to_cocoa, is_in_drag_region,
                measure_window_traffic_light_inset_left_with,
                measure_window_traffic_light_min_x_with, perform_titlebar_double_click,
                plan_traffic_light_layout, position_window_traffic_lights_with,
                resolve_titlebar_double_click_action, system_titlebar_double_click_action,
            },
            clipboard::{MacOsClipboard, PasteboardOps, clipboard_get_text, clipboard_set_text},
            cursor::{
                MacOsCursorBank, build_ns_cursor_from_svg_with, cursor_pixel_size, cursor_source,
                linear_premul_rgba_to_srgb_premul_rgba,
            },
            event_loop::{
                MacOsEventLoop, ModalObserverGuard, acquire_main_run_loop_with,
                call_modal_observer_raw, compute_elapsed_from_target_presentation_ms,
                compute_jit_sample_hold_ms, default_modal_observer, default_wake_source,
                hold_run_loop_ms, noop_wake_perform, run_loop_result_timed_out,
                stealth_activation_policy,
            },
            ime::{
                MacOsImeAction, MacOsImeState, PendingTitlebarDrag, classify_underline_clause_kind,
                extract_ns_text_and_clauses, handle_view_mouse_down_with,
                is_system_menu_equivalent, normalize_replacement_range, record_command_held_key,
                release_command_held_keys, should_bypass_interpret_key_events,
                translate_command_selector, translate_macos_keycode, translate_macos_modifiers,
                utf16_to_byte,
            },
            window::{
                MacOsHost, MacOsWindow, appearance_from_dark, diff_modifier_flags,
                is_on_traffic_light_button_with, is_system_dark_mode, noop_reveal_window,
                refresh_rate_from_hz, run_desktop_with, set_kytrix_window_repositioning,
                stealth_post_create, stealth_window_origin, sync_kytrix_window_traffic_lights,
                sync_weak_window_traffic_lights, translate_other_mouse_button,
                translate_scroll_phase,
            },
            window_ffi::{
                default_activation_policy, default_window_origin, noop_post_create,
                real_reveal_window,
            },
        },
        types::{ChromeLayout, Clipboard, PlatformHost},
    },
    reactive::ReactiveRuntime,
    runtime::types::{
        ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
    },
    style::{Cursor, LayoutStyle, VisualStyle},
    text::mac_fonts::{
        build_targeted_font_context_from_paths, collect_family_paths_with,
        match_family_descriptors, path_from_cf_value, resolve_core_font_paths_for,
        resolve_core_font_paths_with, targeted_font_context, targeted_font_context_with,
    },
    tree::FocusPolicy,
};

fn sample_window_config(title: &str) -> WindowConfig {
    WindowConfig {
        title: String::from(title),
        size: LogicalSize::new(px(300.0), px(200.0)),
        min_size: Some(LogicalSize::new(px(100.0), px(80.0))),
        max_size: Some(LogicalSize::new(px(800.0), px(600.0))),
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    }
}

fn sample_ime_snapshot() -> EditorImeSnapshot {
    EditorImeSnapshot {
        editor_id: 1,
        text: String::from("abc"),
        caret_rect: LogicalRect::new(px(20.0), px(30.0), px(2.0), px(18.0)),
    }
}

fn sample_chrome_fallback() -> ChromeLayout {
    ChromeLayout {
        titlebar_height: 40,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    }
}

#[test]
fn macos_clipboard_isolated_roundtrip_and_failure_ops() {
    let _isolation = HostIsolationGuard::enter();

    struct FailPasteboard;
    impl PasteboardOps for FailPasteboard {
        fn read_string(&self) -> Option<String> {
            None
        }
        fn write_string(&self, _: &str) -> bool {
            false
        }
    }
    assert!(clipboard_get_text(&FailPasteboard).is_err());
    assert!(clipboard_set_text(&FailPasteboard, "x").is_err());

    let mut cb = MacOsClipboard::new();
    assert!(cb.get_text().is_err());
    cb.set_text("isolated-macos").expect("set isolated macos");
    assert_eq!(cb.get_text().expect("get isolated macos"), "isolated-macos");
}

#[test]
fn mac_fonts_targeted_path_collection_and_fallback() {
    let _isolation = HostIsolationGuard::enter();

    let cf_num = CFNumber::new_i32(7);
    let cf_type: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(cf_num) };
    assert!(path_from_cf_value(cf_type).is_none());
    let mut paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            1 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            _ => None,
        },
        &mut paths,
    );
    assert_eq!(paths.len(), 1);
    let _ = match_family_descriptors("__KytrixMissingFontFamily__");
    let empty_paths = resolve_core_font_paths_with(&["A", "B"], &mut |_| None);
    assert!(empty_paths.is_empty());
    assert!(build_targeted_font_context_from_paths(&[]).is_none());
    assert!(
        build_targeted_font_context_from_paths(&[PathBuf::from("/nonexistent/font.ttf")]).is_none()
    );
    let resolved = resolve_core_font_paths_for(&["Helvetica Neue", "Menlo"]);
    assert!(!resolved.is_empty());
    let built = build_targeted_font_context_from_paths(&resolved).expect("built font ctx");
    let (_, fell_back_hit) = targeted_font_context_with(Some(&built), &mut FontContext::new);
    assert!(!fell_back_hit);
    let (_, fell_back_miss) = targeted_font_context_with(None, &mut FontContext::new);
    assert!(fell_back_miss);
    let (_, sys_loaded) = targeted_font_context();
    assert!(!sys_loaded);
}

#[test]
fn macos_chrome_double_click_drag_region_and_traffic_light_layout() {
    let _isolation = HostIsolationGuard::enter();

    assert_eq!(
        resolve_titlebar_double_click_action(Some("Minimize"), true),
        TitlebarDoubleClickAction::Minimize
    );
    assert_eq!(
        resolve_titlebar_double_click_action(Some("Maximize"), true),
        TitlebarDoubleClickAction::Zoom
    );
    assert_eq!(
        resolve_titlebar_double_click_action(None, false),
        TitlebarDoubleClickAction::None
    );
    let _ = system_titlebar_double_click_action(true);
    let (dr, dg, db) = canvas_background_rgb(true);
    let (lr, lg, lb) = canvas_background_rgb(false);
    assert!(dr < lr && dg < lg && db < lb);
    let chrome_rects = ChromeLayout {
        titlebar_height: 40,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: vec![[10, 10, 100, 20]],
    };
    assert!(is_in_drag_region(
        LogicalPoint::new(px(20.0), px(15.0)),
        1.0,
        &chrome_rects
    ));
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(200.0), px(15.0)),
        1.0,
        &chrome_rects
    ));
    let chrome_fallback = ChromeLayout {
        titlebar_height: 40,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    };
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(10.0), px(10.0)),
        1.0,
        &chrome_fallback
    ));
    assert!(is_in_drag_region(
        LogicalPoint::new(px(100.0), px(10.0)),
        1.0,
        &chrome_fallback
    ));
    assert_eq!(flip_cocoa_y(10.0, 100.0), 90.0);
    assert_eq!(
        flip_rect_to_cocoa(5.0, 10.0, 20.0, 12.0, LogicalSize::new(px(100.0), px(80.0))),
        (5.0, 58.0, 20.0, 12.0)
    );

    let theme_bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
    let anc_mac15 = [
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 572.0), NSSize::new(800.0, 28.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 572.0), NSSize::new(800.0, 28.0)),
            flipped: false,
        },
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 28.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 28.0)),
            flipped: false,
        },
    ];
    let btns_mac15 = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 7.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(27.0, 6.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(27.0, 7.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(47.0, 6.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(47.0, 7.0), NSSize::new(14.0, 14.0)),
        },
    ];
    assert!(
        plan_traffic_light_layout(0.0, 7.0, 2.0, theme_bounds, false, &anc_mac15, &btns_mac15)
            .is_empty()
    );
    assert!(
        plan_traffic_light_layout(40.0, 7.0, 2.0, theme_bounds, false, &[], &btns_mac15).is_empty()
    );
    assert!(
        plan_traffic_light_layout(40.0, 7.0, 2.0, theme_bounds, false, &anc_mac15, &[]).is_empty()
    );
    let plan15 =
        plan_traffic_light_layout(40.0, 7.0, 2.0, theme_bounds, false, &anc_mac15, &btns_mac15);
    assert!(!plan15.is_empty());
    assert_eq!(plan15.ancestor_frames.len(), 2);
    assert_eq!(plan15.ancestor_frames[0].1.origin.y, 560.0);
    assert_eq!(plan15.ancestor_frames[0].1.size.height, 40.0);
    assert_eq!(plan15.ancestor_frames[1].1.size.height, 40.0);
    assert_eq!(plan15.button_origins.len(), 3);
    assert_eq!(plan15.button_origins[0].1, NSPoint::new(9.0, 12.0));
    assert_eq!(plan15.button_origins[1].1, NSPoint::new(29.0, 12.0));
    assert_eq!(plan15.button_origins[2].1, NSPoint::new(49.0, 12.0));

    let anc_mac15_done = [
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 560.0), NSSize::new(800.0, 40.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 560.0), NSSize::new(800.0, 40.0)),
            flipped: false,
        },
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 40.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 40.0)),
            flipped: false,
        },
    ];
    let btns_mac15_done = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(9.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(9.0, 13.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(29.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(29.0, 13.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(49.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(49.0, 13.0), NSSize::new(14.0, 14.0)),
        },
    ];
    assert!(
        plan_traffic_light_layout(
            40.0,
            7.0,
            2.0,
            theme_bounds,
            false,
            &anc_mac15_done,
            &btns_mac15_done
        )
        .is_empty()
    );

    let btns_degenerate_x = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 13.0), NSSize::new(0.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(47.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(47.0, 13.0), NSSize::new(0.0, 14.0)),
        },
    ];
    let plan_degen = plan_traffic_light_layout(
        40.0,
        7.0,
        2.0,
        theme_bounds,
        false,
        &anc_mac15_done,
        &btns_degenerate_x,
    );
    assert_eq!(plan_degen.button_origins[0].1, NSPoint::new(9.0, 12.0));
    let btns_zero_w = [TrafficLightButtonMetrics {
        frame: NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(0.0, 16.0)),
        alignment_rect: NSRect::new(NSPoint::new(7.0, 13.0), NSSize::new(0.0, 14.0)),
    }];
    assert!(
        plan_traffic_light_layout(
            40.0,
            7.0,
            2.0,
            theme_bounds,
            false,
            &anc_mac15_done,
            &btns_zero_w,
        )
        .is_empty()
    );

    let anc_tahoe = [
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 568.0), NSSize::new(800.0, 32.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 568.0), NSSize::new(800.0, 32.0)),
            flipped: true,
        },
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 32.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 32.0)),
            flipped: true,
        },
    ];
    let btns_tahoe = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(12.0, 7.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(34.0, 7.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(34.0, 8.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(56.0, 7.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(56.0, 8.0), NSSize::new(16.0, 16.0)),
        },
    ];
    let plan_tahoe =
        plan_traffic_light_layout(40.0, 12.0, 2.0, theme_bounds, true, &anc_tahoe, &btns_tahoe);
    assert_eq!(plan_tahoe.ancestor_frames[0].1.origin.y, 0.0);
    assert_eq!(plan_tahoe.button_origins[0].1, NSPoint::new(12.0, 11.0));

    let btns_in_group = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 1.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(22.0, 0.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(22.0, 1.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(44.0, 0.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(44.0, 1.0), NSSize::new(16.0, 16.0)),
        },
    ];
    let anc_narrow_group = [
        anc_mac15_done[0],
        anc_mac15_done[1],
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(60.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(60.0, 18.0)),
            flipped: false,
        },
    ];
    let plan_narrow = plan_traffic_light_layout(
        40.0,
        7.0,
        2.0,
        theme_bounds,
        false,
        &anc_narrow_group,
        &btns_in_group,
    );
    assert_eq!(plan_narrow.group_move, Some((2, NSPoint::new(9.0, 11.0))));
    let anc_narrow_x_only = [
        anc_mac15_done[0],
        anc_mac15_done[1],
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 11.0), NSSize::new(60.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 11.0), NSSize::new(60.0, 18.0)),
            flipped: false,
        },
    ];
    let plan_narrow_x = plan_traffic_light_layout(
        40.0,
        7.0,
        2.0,
        theme_bounds,
        false,
        &anc_narrow_x_only,
        &btns_in_group,
    );
    assert_eq!(plan_narrow_x.group_move, Some((2, NSPoint::new(9.0, 11.0))));
    let anc_narrow_done = [
        anc_mac15_done[0],
        anc_mac15_done[1],
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(9.0, 11.0), NSSize::new(60.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(9.0, 11.0), NSSize::new(60.0, 18.0)),
            flipped: false,
        },
    ];
    assert!(
        plan_traffic_light_layout(
            40.0,
            7.0,
            2.0,
            theme_bounds,
            false,
            &anc_narrow_done,
            &btns_in_group
        )
        .is_empty()
    );

    assert_eq!(compute_traffic_light_inset_for_span(54.0, 7.0), 72.0);
    assert_eq!(compute_traffic_light_inset_for_span(60.0, 12.0), 84.0);
    assert_eq!(compute_traffic_light_inset_for_span(40.0, 5.0), 72.0);
    assert_eq!(
        compute_centered_delta_x(7.0, 0.0, 7.0, 7.0, 800.0, 7.0, 2.0),
        0.0
    );
    assert_eq!(
        compute_centered_delta_x(7.0, 54.0, 7.0, 61.0, 800.0, 0.0, 2.0),
        2.0
    );
    assert_eq!(
        compute_centered_delta_x(7.0, 54.0, 7.0, 61.0, 40.0, 7.0, 2.0),
        2.0
    );
    assert_eq!(
        compute_centered_delta_x(7.0, 54.0, 7.0, 61.0, 62.0, 7.0, 2.0),
        1.0
    );
    assert_eq!(
        compute_centered_origin_y(
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(14.0, 18.0)),
            NSRect::new(NSPoint::new(7.0, 7.0), NSSize::new(14.0, 14.0)),
            20.0,
            40.0,
            2.0,
        ),
        12.0
    );
    assert_eq!(
        compute_centered_origin_y(
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 15.0)),
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 0.0)),
            20.0,
            40.0,
            2.0,
        ),
        12.5
    );
    assert_eq!(
        compute_centered_origin_y(
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 15.0)),
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 15.0)),
            20.0,
            10.0,
            1.0,
        ),
        13.0
    );
    assert_eq!(
        compute_traffic_light_inset_left(&[], 0.0),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
    assert_eq!(
        compute_traffic_light_inset_left(
            &[NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(0.0, 14.0))],
            0.0,
        ),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
    assert_eq!(
        compute_traffic_light_inset_left(
            &[
                NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(14.0, 14.0)),
                NSRect::new(NSPoint::new(47.0, 12.0), NSSize::new(14.0, 14.0)),
            ],
            7.0,
        ),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
    assert_eq!(
        compute_traffic_light_inset_left(
            &[
                NSRect::new(NSPoint::new(14.0, 11.0), NSSize::new(16.0, 16.0)),
                NSRect::new(NSPoint::new(60.0, 11.0), NSSize::new(16.0, 16.0)),
            ],
            0.0,
        ),
        90.0
    );
    assert_eq!(measure_window_traffic_light_min_x_with(&mut |_| None), 0.0);
    assert_eq!(
        measure_window_traffic_light_min_x_with(&mut |_| Some(NSRect::new(
            NSPoint::new(7.0, 12.0),
            NSSize::new(0.0, 14.0)
        ))),
        0.0
    );
    assert_eq!(
        measure_window_traffic_light_inset_left_with(7.0, &mut |_| None),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
}

#[test]
fn macos_clipboard_cursor_pixel_format_and_event_loop_hold() {
    let _isolation = HostIsolationGuard::enter();

    struct ErrPasteboard;
    impl PasteboardOps for ErrPasteboard {
        fn read_string(&self) -> Option<String> {
            None
        }
        fn write_string(&self, _: &str) -> bool {
            false
        }
    }
    struct OkPasteboard;
    impl PasteboardOps for OkPasteboard {
        fn read_string(&self) -> Option<String> {
            Some(String::from("ok"))
        }
        fn write_string(&self, _: &str) -> bool {
            true
        }
    }
    assert!(clipboard_get_text(&ErrPasteboard).is_err());
    assert!(clipboard_set_text(&ErrPasteboard, "x").is_err());
    assert_eq!(clipboard_get_text(&OkPasteboard).unwrap(), "ok");
    assert!(clipboard_set_text(&OkPasteboard, "x").is_ok());
    let mut cb = MacOsClipboard::new();
    cb.set_text("isolated").expect("set isolated");
    assert_eq!(cb.get_text().expect("get isolated"), "isolated");

    assert_eq!(cursor_pixel_size(ScaleFactor::ONE), 24);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(2.0)), 48);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(3.0)), 72);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(f32::NAN)), 24);
    let mut dst_px = [0u8; 12];
    linear_premul_rgba_to_srgb_premul_rgba(
        &[0, 0, 0, 0, 255, 128, 64, 255, 64, 32, 16, 128],
        &mut dst_px,
    );
    assert_eq!(&dst_px[0..4], &[0, 0, 0, 0]);
    assert_eq!(dst_px[7], 255);
    assert_eq!(dst_px[11], 128);

    assert_eq!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, true), 0.0);
    assert_eq!(
        compute_jit_sample_hold_ms(f64::NAN, 1.0, 0.0, false, false),
        0.0
    );
    assert!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, false) > 0.0);
    assert!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, true, false) > 0.0);
    assert_eq!(
        compute_jit_sample_hold_ms(60.0, 15.8, 0.0, false, false),
        0.0
    );
    assert_eq!(
        compute_elapsed_from_target_presentation_ms(60.0, None, 0.0, 3.0),
        3.0
    );
    assert!(compute_elapsed_from_target_presentation_ms(60.0, Some(10.010), 10.000, 0.0) > 0.0);
    let _ = (default_activation_policy(), stealth_activation_policy());
    let woken_flag = AtomicBool::new(true);
    let disp_ev = Dispatcher::new();
    hold_run_loop_ms(0.1, &disp_ev, &woken_flag, &|| false);
    hold_run_loop_ms(5.0, &disp_ev, &woken_flag, &|| true);
    hold_run_loop_ms(5.0, &disp_ev, &woken_flag, &|| false);
    woken_flag.store(false, Ordering::SeqCst);
    hold_run_loop_ms(1.0, &disp_ev, &woken_flag, &|| false);
    assert!(!run_loop_result_timed_out(
        objc2_core_foundation::CFRunLoopRunResult::Stopped
    ));
    assert!(
        std::thread::spawn(|| MacOsEventLoop::new(Dispatcher::new()).is_err())
            .join()
            .unwrap()
    );
}

#[test]
fn macos_ime_state_selectors_keycodes_and_a11y_point() {
    let _isolation = HostIsolationGuard::enter();

    assert_eq!(utf16_to_byte("a😀b", 0), 0);
    assert_eq!(utf16_to_byte("a😀b", 1), 1);
    assert_eq!(utf16_to_byte("a😀b", 3), 5);
    assert_eq!(utf16_to_byte("a😀b", 99), 6);
    assert_eq!(
        classify_underline_clause_kind(Some(NSUnderlineStyle::Thick.0), false),
        ImeClauseKind::Target
    );
    assert_eq!(
        classify_underline_clause_kind(Some(NSUnderlineStyle::Single.0), true),
        ImeClauseKind::Converted
    );
    assert_eq!(
        classify_underline_clause_kind(Some(0), false),
        ImeClauseKind::Raw
    );
    assert_eq!(
        classify_underline_clause_kind(None, false),
        ImeClauseKind::Raw
    );
    assert!(normalize_replacement_range(NSRange::new(NSNotFound as usize, 0)).is_none());
    assert_eq!(
        normalize_replacement_range(NSRange::new(2, 3)),
        Some((2, 3))
    );
    let ns_s = NSString::from_str("hello");
    assert_eq!(extract_ns_text_and_clauses(&ns_s).0, "hello");
    let ns_attr = unsafe {
        let key = NSUnderlineStyleAttributeName;
        let val: Retained<AnyObject> =
            Retained::cast_unchecked(NSNumber::new_isize(NSUnderlineStyle::Thick.0));
        let dict = NSDictionary::from_slices(&[key], &[&*val]);
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns_s,
            Some(&dict),
        )
    };
    let (attr_txt, attr_clauses) = extract_ns_text_and_clauses(&ns_attr);
    assert_eq!(attr_txt, "hello");
    assert_eq!(attr_clauses.len(), 1);
    let ns_color_attr = unsafe {
        let key = NSUnderlineColorAttributeName;
        let val: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_isize(1));
        let dict = NSDictionary::from_slices(&[key], &[&*val]);
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns_s,
            Some(&dict),
        )
    };
    assert!(extract_ns_text_and_clauses(&ns_color_attr).1.is_empty());
    let ns_img = NSImage::new();
    assert!(extract_ns_text_and_clauses(&ns_img).0.is_empty());

    let mut ime = MacOsImeState::default();
    assert!(ime.discard_marked_text().is_none());
    assert!(ime.attributed_substring_range(0, 5).is_none());
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(0.0), px(0.0))),
        NSNotFound as usize
    );
    let snap = EditorImeSnapshot {
        editor_id: 1,
        text: String::from("abc"),
        caret_rect: LogicalRect::new(px(20.0), px(30.0), px(2.0), px(18.0)),
    };
    let out1 = ime.sync_snapshot(Some(&snap));
    assert!(out1.should_invalidate_coords);
    assert!(!out1.should_discard_marked);
    assert!(matches!(
        ime.apply_action(MacOsImeAction::SetMarkedText {
            text: String::from("nihao"),
            sel_loc_utf16: 0,
            sel_len_utf16: 5,
            replace_range_utf16: Some((0, 1)),
            clauses: SmallVec::new(),
        }),
        InputKind::Ime(ImeEvent::Preedit(_))
    ));
    assert!(ime.has_marked_text());
    assert!(ime.attributed_substring_range(0, 0).is_none());
    assert_eq!(
        ime.attributed_substring_range(1, 3).map(|s| s.0),
        Some("iha")
    );
    assert_eq!(
        translate_macos_modifiers(
            NSEventModifierFlags::Shift
                | NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Command
        ),
        Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META
    );
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(5.0), px(35.0))),
        0
    );
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(40.0), px(35.0))),
        5
    );
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(40.0), px(100.0))),
        NSNotFound as usize
    );
    assert!(matches!(ime.discard_marked_text(), Some(ImeEvent::Cancel)));
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(5.0), px(35.0))),
        0
    );
    assert!(matches!(
        ime.set_marked_text("", 0, 0, None, SmallVec::new()),
        ImeEvent::Preedit(_)
    ));
    let _ = ime.apply_action(MacOsImeAction::UnmarkText);
    let _ = ime.apply_action(MacOsImeAction::InsertText {
        text: String::from("你好"),
        replace_range_utf16: None,
    });
    let _ = ime.apply_action(MacOsImeAction::CommandSelector {
        selector: String::from("deleteBackward:"),
        key_code: 51,
        repeat: false,
        modifiers: Modifiers::empty(),
    });
    let _ = ime.candidate_rect_cocoa(LogicalSize::new(px(200.0), px(200.0)));
    let snap2 = EditorImeSnapshot {
        editor_id: 2,
        text: String::from("xyz"),
        caret_rect: LogicalRect::new(px(25.0), px(30.0), px(2.0), px(18.0)),
    };
    let _ = ime.set_marked_text("pre", 0, 1, None, SmallVec::new());
    let out2 = ime.sync_snapshot(Some(&snap2));
    assert!(out2.should_discard_marked);
    let _ = ime.sync_snapshot(None);

    for sel_name in [
        "deleteBackward:",
        "deleteWordBackward:",
        "deleteToBeginningOfLine:",
        "deleteForward:",
        "deleteWordForward:",
        "deleteToEndOfLine:",
        "insertNewline:",
        "insertTab:",
        "insertBacktab:",
        "cancelOperation:",
        "moveLeft:",
        "moveLeftAndModifySelection:",
        "moveWordLeft:",
        "moveWordLeftAndModifySelection:",
        "moveRight:",
        "moveRightAndModifySelection:",
        "moveWordRight:",
        "moveWordRightAndModifySelection:",
        "moveUp:",
        "moveUpAndModifySelection:",
        "moveDown:",
        "moveDownAndModifySelection:",
        "moveToBeginningOfLine:",
        "moveToBeginningOfLineAndModifySelection:",
        "moveToEndOfLine:",
        "moveToEndOfLineAndModifySelection:",
        "pageUp:",
        "pageUpAndModifySelection:",
        "pageDown:",
        "pageDownAndModifySelection:",
        "selectAll:",
        "unknownSelector:",
    ] {
        let _ = translate_command_selector(sel_name, 0, false, Modifiers::empty());
    }
    assert!(is_system_menu_equivalent(KeyCode::KeyQ, Modifiers::META));
    assert!(!is_system_menu_equivalent(KeyCode::KeyA, Modifiers::META));
    assert!(should_bypass_interpret_key_events(
        true,
        false,
        Modifiers::META
    ));
    assert!(!should_bypass_interpret_key_events(
        true,
        true,
        Modifiers::META
    ));
    let _ = translate_macos_modifiers(
        NSEventModifierFlags::Shift
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Command,
    );
    for kc in [
        0u16, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
        48, 49, 50, 51, 53, 54, 55, 56, 58, 59, 60, 61, 62, 65, 67, 69, 71, 75, 76, 78, 81, 82, 83,
        84, 85, 86, 87, 88, 89, 91, 92, 96, 97, 98, 99, 100, 101, 103, 109, 111, 114, 115, 116,
        117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 250,
    ] {
        let _ = translate_macos_keycode(kc);
    }
    let mut held = Vec::new();
    record_command_held_key(&mut held, KeyCode::KeyC, true, Modifiers::META);
    record_command_held_key(&mut held, KeyCode::KeyC, false, Modifiers::META);
    record_command_held_key(&mut held, KeyCode::KeyV, true, Modifiers::META);
    let mut out_rel = Vec::new();
    release_command_held_keys(&mut held, Modifiers::empty(), &mut out_rel);
    assert_eq!(out_rel.len(), 1);

    assert_eq!(
        translate_scroll_phase(NSEventPhase::Began, NSEventPhase::None),
        ScrollPhase::Begin
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Ended, NSEventPhase::None),
        ScrollPhase::End
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Changed, NSEventPhase::Changed),
        ScrollPhase::Momentum
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Changed, NSEventPhase::None),
        ScrollPhase::Update
    );
    assert_eq!(translate_other_mouse_button(2).0, PointerButton::Middle);
    assert_eq!(translate_other_mouse_button(3).0, PointerButton::Back);
    assert_eq!(translate_other_mouse_button(4).0, PointerButton::Forward);
    assert_eq!(translate_other_mouse_button(5).0, PointerButton::Other(5));
    let _ = diff_modifier_flags(
        Modifiers::empty(),
        Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META,
        60,
    );
    let _ = diff_modifier_flags(
        Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META,
        Modifiers::empty(),
        62,
    );
    let _ = diff_modifier_flags(Modifiers::empty(), Modifiers::CTRL | Modifiers::ALT, 61);
    let _ = diff_modifier_flags(Modifiers::empty(), Modifiers::META, 54);
    let _ = (
        is_system_dark_mode(),
        default_window_origin(),
        stealth_window_origin(),
    );

    raise_events(None);
    let _ = to_accesskit_point(NSPoint::new(10.0, 20.0));
    unsafe {
        assert!(retain_autoreleased_array(std::ptr::null_mut()).is_none());
        assert!(retain_autoreleased_object(std::ptr::null_mut()).is_none());
    }
}

#[test]
fn macos_modal_observer_guard_and_run_loop_helpers() {
    let _isolation = HostIsolationGuard::enter();
    unsafe {
        noop_wake_perform(std::ptr::null_mut());
        call_modal_observer_raw(std::ptr::null_mut());
    }
    assert!(acquire_main_run_loop_with(&mut || None, &mut CFRunLoop::current).is_some());
    assert!(acquire_main_run_loop_with(&mut || None, &mut || None).is_none());

    let cur_rl = CFRunLoop::current().expect("current run loop");
    let obs_modal = Arc::new(AtomicBool::new(false));
    let slot_cell = std::rc::Rc::new(std::cell::Cell::new(
        std::ptr::null_mut::<std::ffi::c_void>(),
    ));
    let obs_calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let slot_cb = std::rc::Rc::clone(&slot_cell);
    let calls_cb = std::rc::Rc::clone(&obs_calls);
    let mut obs_cb = move || {
        let next = calls_cb.get() + 1;
        calls_cb.set(next);
        if next == 1 {
            unsafe {
                call_modal_observer_raw(slot_cb.get());
            }
        }
    };
    assert!(
        ModalObserverGuard::enter_with(
            &cur_rl,
            Arc::clone(&obs_modal),
            &mut obs_cb as *mut dyn FnMut(),
            &mut |_| None,
        )
        .is_none()
    );
    let mut obs_guard = ModalObserverGuard::enter(
        &cur_rl,
        Arc::clone(&obs_modal),
        &mut obs_cb as *mut dyn FnMut(),
    )
    .expect("modal guard");
    slot_cell.set(obs_guard.slot_ptr());
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 0);
    obs_modal.store(true, Ordering::SeqCst);
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 2);
    obs_guard.deactivate();
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 2);
    drop(obs_guard);

    let t0 = std::time::Instant::now();
    let mut now_step = 0usize;
    crate::platform::macos::event_loop::run_loop_until_with(
        t0 + std::time::Duration::from_millis(5),
        &|| false,
        &mut || {
            now_step += 1;
            if now_step == 1 {
                t0
            } else {
                t0 + std::time::Duration::from_millis(20)
            }
        },
        &mut |_| CFRunLoopRunResult::HandledSource,
    );
}

#[test]
fn macos_cursor_bank_event_loop_sources_and_modal_pump() {
    let _isolation = HostIsolationGuard::enter();

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let _app = NSApplication::sharedApplication(mtm);
    let all_cursors = [
        Cursor::Default,
        Cursor::Pointer,
        Cursor::Text,
        Cursor::Grab,
        Cursor::Grabbing,
        Cursor::ResizeNwse,
        Cursor::ResizeNesw,
        Cursor::ResizeNs,
        Cursor::ResizeEw,
        Cursor::Crosshair,
        Cursor::Move,
        Cursor::NotAllowed,
        Cursor::RowResize,
    ];
    let mut bank = MacOsCursorBank::default();
    for &c in &all_cursors {
        let _ = cursor_source(c);
        let _ = bank.resolve(c, ScaleFactor::ONE);
        let _ = bank.resolve(c, ScaleFactor::ONE);
    }
    bank.apply(Cursor::ResizeNwse, ScaleFactor::new(2.0));
    for c in [Cursor::Default, Cursor::ResizeNwse] {
        if let crate::platform::macos::cursor::CursorSource::Svg(svg) = cursor_source(c) {
            let _ = build_ns_cursor_from_svg_with(svg, 24, &mut |_, _| None);
        }
    }
    let ev_loop = MacOsEventLoop::new(Dispatcher::new()).expect("event loop");
    unsafe {
        noop_wake_perform(std::ptr::null_mut());
        call_modal_observer_raw(std::ptr::null_mut());
    }
    assert!(acquire_main_run_loop_with(&mut || None, &mut CFRunLoop::current).is_some());
    assert!(acquire_main_run_loop_with(&mut || None, &mut || None).is_none());
    assert!(
        MacOsEventLoop::new_with(Dispatcher::new(), &mut || None, &mut default_wake_source)
            .is_err()
    );
    assert!(
        MacOsEventLoop::new_with(Dispatcher::new(), &mut CFRunLoop::current, &mut |_| None,)
            .is_err()
    );
    let cur_rl = CFRunLoop::current().expect("current run loop");
    let obs_modal = Arc::new(AtomicBool::new(false));
    let slot_cell = std::rc::Rc::new(std::cell::Cell::new(
        std::ptr::null_mut::<std::ffi::c_void>(),
    ));
    let obs_calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let slot_cb = std::rc::Rc::clone(&slot_cell);
    let calls_cb = std::rc::Rc::clone(&obs_calls);
    let mut obs_cb = move || {
        let next = calls_cb.get() + 1;
        calls_cb.set(next);
        if next == 1 {
            unsafe {
                call_modal_observer_raw(slot_cb.get());
            }
        }
    };
    assert!(
        ModalObserverGuard::enter_with(
            &cur_rl,
            Arc::clone(&obs_modal),
            &mut obs_cb as *mut dyn FnMut(),
            &mut |_| None,
        )
        .is_none()
    );
    let mut obs_guard = ModalObserverGuard::enter(
        &cur_rl,
        Arc::clone(&obs_modal),
        &mut obs_cb as *mut dyn FnMut(),
    )
    .expect("modal guard");
    slot_cell.set(obs_guard.slot_ptr());
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 0);
    obs_modal.store(true, Ordering::SeqCst);
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 2);
    obs_guard.deactivate();
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 2);
    drop(obs_guard);

    ev_loop.wait_for_next_frame_with(false, 1.0, &|| false, &|| true, &|_| {});
    ev_loop.wait_for_next_frame_with(true, 1.0, &|| true, &|| false, &|_| {});
    ev_loop.wait_for_next_frame_with(true, 2.0, &|| false, &|| false, &|_| {});
    ev_loop.wait_for_next_frame_with_ops(
        false,
        5.0,
        &|| false,
        &|| false,
        &|_| {},
        &mut std::time::Instant::now,
        &mut |_| CFRunLoopRunResult::TimedOut,
    );
    let op_t0 = std::time::Instant::now();
    let mut op_now_calls = 0usize;
    ev_loop.wait_for_next_frame_with_ops(
        true,
        5.0,
        &|| false,
        &|| false,
        &|_| {},
        &mut || {
            op_now_calls += 1;
            if op_now_calls <= 2 {
                op_t0
            } else {
                op_t0 + std::time::Duration::from_millis(50)
            }
        },
        &mut |_| CFRunLoopRunResult::HandledSource,
    );
}

#[test]
fn macos_window_properties_layout_ime_snapshot_and_queued_a11y() {
    let _isolation = HostIsolationGuard::enter();
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    assert_eq!(refresh_rate_from_hz(f64::NAN), 60.0);
    assert_eq!(refresh_rate_from_hz(120.0), 120.0);
    assert_eq!(appearance_from_dark(true), Appearance::Dark);
    assert_eq!(appearance_from_dark(false), Appearance::Light);
    assert!(!is_on_traffic_light_button_with(
        NSPoint::new(10.0, 10.0),
        &mut |_| None
    ));
    assert!(!is_on_traffic_light_button_with(
        NSPoint::new(100.0, 100.0),
        &mut |_| Some(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(12.0, 12.0)
        ))
    ));
    assert!(is_on_traffic_light_button_with(
        NSPoint::new(15.0, 15.0),
        &mut |_| Some(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(12.0, 12.0)
        ))
    ));

    let cfg = sample_window_config("mac-seams");
    let snap = sample_ime_snapshot();
    let chrome_fallback = sample_chrome_fallback();
    assert!(
        std::thread::spawn(
            || MacOsWindow::create(&WindowConfig::default(), Dispatcher::new()).is_err()
        )
        .join()
        .unwrap()
    );
    let mut mac_win = MacOsWindow::create(&cfg, Dispatcher::new()).expect("mac win");
    mac_win.update_refresh_rate(f64::NAN);
    mac_win.update_refresh_rate(120.0);
    mac_win.reveal_after_first_present_with(&|_| true);
    mac_win.reveal_after_first_present();
    mac_win.attach_display_link();
    mac_win.update_refresh_rate(120.0);
    let _ = mac_win.metal_layer();
    let _ = mac_win.display_link_slot();
    mac_win.set_display_link_paused(false);
    mac_win.set_display_link_paused(true);
    let _ = mac_win.has_display_link_drawable();
    mac_win.set_in_modal_loop(true);
    assert!(mac_win.is_in_modal_loop());
    mac_win.set_in_modal_loop(false);
    assert!(!mac_win.is_in_modal_loop());
    let cur_dark = is_system_dark_mode();
    mac_win.notify_appearance(cur_dark);
    mac_win.notify_appearance(!cur_dark);
    mac_win.notify_appearance(!cur_dark);
    mac_win.notify_appearance(cur_dark);
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: 0,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    mac_win.set_chrome_layout(chrome_fallback);
    mac_win.set_cursor(Cursor::Pointer);
    mac_win.set_cursor(Cursor::Pointer);
    mac_win.set_dark_mode(false);
    mac_win.set_dark_mode(true);
    mac_win.set_dark_mode(!is_system_dark_mode());
    let dpr_scale = f64::from(mac_win.scale_factor().value().max(1.0));
    let assert_traffic_lights_centered =
        |w: &crate::platform::macos::window::KytrixWindow,
         expected_titlebar_h: f64,
         inset_left: f64| {
            let win_h = w.frame().size.height;
            let mut ys = Vec::new();
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            for kind in [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ] {
                let btn = w.standardWindowButton(kind).expect("std btn");
                let align_bounds = btn.alignmentRectForFrame(btn.bounds());
                let in_win = btn.convertRect_toView(align_bounds, None);
                let mid_from_top = win_h - (in_win.origin.y + in_win.size.height * 0.5);
                assert!(
                    (mid_from_top - expected_titlebar_h * 0.5).abs() <= 0.51,
                    "button {kind:?} mid_from_top={mid_from_top} expected={}",
                    expected_titlebar_h * 0.5
                );
                min_x = min_x.min(in_win.origin.x);
                max_x = max_x.max(in_win.origin.x + in_win.size.width);
                ys.push(in_win.origin.y);
            }
            assert!((ys[0] - ys[1]).abs() <= 0.01 && (ys[1] - ys[2]).abs() <= 0.01);
            let left_margin = min_x;
            let right_margin = inset_left - max_x;
            assert!(
                (left_margin - right_margin).abs() <= 0.51,
                "horizontal centering left={left_margin} right={right_margin} inset={inset_left}"
            );
        };
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: (f64::from(MACOS_TITLEBAR_HEIGHT) * dpr_scale).round() as i32,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    let measured_inset = f64::from(mac_win.traffic_light_inset_left());
    assert!(measured_inset >= f64::from(MACOS_TRAFFIC_LIGHT_INSET_LEFT));
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    sync_weak_window_traffic_lights(&Weak::default());
    set_kytrix_window_repositioning(mac_win.kytrix_window(), true);
    sync_kytrix_window_traffic_lights(mac_win.kytrix_window());
    set_kytrix_window_repositioning(mac_win.kytrix_window(), false);
    mac_win.kytrix_window().setFrame_display(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(340.0, 220.0)),
        false,
    );
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.kytrix_window().setFrame_display_animate(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(300.0, 200.0)),
        false,
        false,
    );
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_title("mac-seams-title");
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.kytrix_window().orderOut(None);
    mac_win.kytrix_window().orderFront(None);
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.kytrix_window().layoutIfNeeded();
    mac_win.kytrix_window().update();
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: 0,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: (48.0 * dpr_scale).round() as i32,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    assert_traffic_lights_centered(mac_win.kytrix_window(), 48.0, measured_inset);
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: (f64::from(MACOS_TITLEBAR_HEIGHT) * dpr_scale).round() as i32,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_title("mac-seams");

    let kw = mac_win.kytrix_window();
    let root_v = NSView::new(mtm);
    let cont_v = NSView::new(mtm);
    let grp_v = NSView::new(mtm);
    let btn_v = NSView::new(mtm);
    let detached_v = NSView::new(mtm);
    root_v.addSubview(&cont_v);
    cont_v.addSubview(&grp_v);
    assert!(collect_titlebar_ancestors(Retained::clone(&root_v), &root_v).is_none());
    assert!(collect_titlebar_ancestors(Retained::clone(&detached_v), &root_v).is_none());
    let collected = collect_titlebar_ancestors(Retained::clone(&grp_v), &root_v).expect("chain");
    assert_eq!(collected.len(), 2);
    let mut synth_plan = TrafficLightLayoutPlan::default();
    synth_plan.ancestor_frames.push((
        0,
        NSRect::new(NSPoint::new(0.0, 10.0), NSSize::new(100.0, 40.0)),
    ));
    synth_plan.group_move = Some((1, NSPoint::new(12.0, 11.0)));
    synth_plan.button_origins.push((0, NSPoint::new(7.0, 12.0)));
    apply_traffic_light_plan(&[&cont_v, &grp_v], &[&btn_v], &synth_plan);
    assert_eq!(cont_v.frame().size.height, 40.0);
    assert_eq!(grp_v.frame().origin, NSPoint::new(12.0, 11.0));
    assert_eq!(btn_v.frame().origin, NSPoint::new(7.0, 12.0));

    let detached_btn = NSButton::new(mtm);
    let detached_host = NSView::new(mtm);
    let detached_host_btn = NSButton::new(mtm);
    detached_host.addSubview(&detached_host_btn);
    let unrelated_theme = NSView::new(mtm);
    assert!(!position_window_traffic_lights_with(
        kw,
        0.0,
        7.0,
        false,
        &mut |_| None,
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        true,
        &mut |_| None,
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |_| None,
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| (kind == NSWindowButton::CloseButton).then(|| Retained::clone(&detached_btn)),
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| (kind == NSWindowButton::CloseButton)
            .then(|| Retained::clone(&detached_host_btn)),
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| kw.standardWindowButton(kind),
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| kw.standardWindowButton(kind),
        &mut || Some(Retained::clone(&unrelated_theme)),
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        f64::from(MACOS_TITLEBAR_HEIGHT),
        7.0,
        false,
        &mut |kind| kw.standardWindowButton(kind),
        &mut || kw.contentView().and_then(|cv| unsafe { cv.superview() }),
    ));
    mac_win.sync_ime_state_with(Some(&snap), None);
    mac_win.sync_ime_state(Some(&snap));
    mac_win.sync_ime_state(None);
    let mut app_w = App::new();
    let wid_w = app_w.create_window("a11y", cfg.size, ScaleFactor::ONE);
    {
        let w = app_w.window_mut(wid_w).unwrap();
        let r_n = w.root();
        let b_n = w
            .create_box(r_n, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.set_focus_policy(b_n, FocusPolicy::TabStop);
        assert!(!w.is_popup_root(b_n));
    }

    let q_disp = Dispatcher::new();
    let mut q_handler = QueuedActionHandler {
        queue: std::sync::Arc::new(parking_lot::Mutex::new(Vec::new())),
        dispatcher: q_disp,
    };
    q_handler.do_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: AkNodeId(1),
        data: None,
    });
    assert_eq!(q_handler.queue.lock().len(), 1);
    let _ = MacOsA11yAdapter::sync_window;
}

#[test]
fn macos_kytrix_window_responder_events_ime_scroll_and_resizing() {
    let _isolation = HostIsolationGuard::enter();
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let ev_loop = MacOsEventLoop::new(Dispatcher::new()).expect("event loop");
    let cfg = sample_window_config("mac-responder");
    let snap = sample_ime_snapshot();
    let mut mac_win = MacOsWindow::create(&cfg, Dispatcher::new()).expect("mac win");
    mac_win.set_chrome_layout(sample_chrome_fallback());
    let mut app_w = App::new();
    let wid_w = app_w.create_window("a11y", cfg.size, ScaleFactor::ONE);

    fn find_kytrix_window(app: &NSApplication, title: &str) -> Retained<objc2_app_kit::NSWindow> {
        app.windows()
            .iter()
            .filter(|w| w.title().to_string() == title)
            .last()
            .expect("kytrix ns win")
    }
    let ns_win = find_kytrix_window(&app, &cfg.title);
    noop_post_create(&ns_win);
    noop_reveal_window(&ns_win);
    stealth_post_create(&ns_win);
    real_reveal_window(&ns_win);
    ns_win.orderOut(None);
    perform_titlebar_double_click(&ns_win, false);
    fn restore_user_default(
        defaults: &NSUserDefaults,
        key: &NSString,
        val: Option<Retained<AnyObject>>,
    ) {
        unsafe {
            if let Some(v) = val {
                defaults.setObject_forKey(Some(&v), key);
            } else {
                defaults.removeObjectForKey(key);
            }
        }
    }
    let defaults = NSUserDefaults::standardUserDefaults();
    let dbl_key = ns_string!("AppleActionOnDoubleClick");
    let prev_dbl = defaults.objectForKey(dbl_key);
    let max_str = NSString::from_str("Maximize");
    unsafe {
        defaults.setObject_forKey(Some(&max_str), dbl_key);
    }
    let some_prev = defaults.objectForKey(dbl_key);
    assert!(some_prev.is_some());
    perform_titlebar_double_click(&ns_win, true);
    ns_win.setFrame_display(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(300.0, 200.0)),
        false,
    );
    let min_str = NSString::from_str("Minimize");
    unsafe {
        defaults.setObject_forKey(Some(&min_str), dbl_key);
    }
    perform_titlebar_double_click(&ns_win, true);
    let missing_key = ns_string!("KytrixTestMissingUserDefaultKey");
    let none_prev = defaults.objectForKey(missing_key);
    assert!(none_prev.is_none());
    restore_user_default(&defaults, dbl_key, some_prev);
    restore_user_default(&defaults, missing_key, none_prev);
    restore_user_default(&defaults, dbl_key, prev_dbl);
    unsafe {
        for name in [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] {
            app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
    }
    app.setAppearance(None);
    mac_win.sync_a11y(app_w.window_mut(wid_w).unwrap());
    let view = ns_win.contentView().expect("content view");
    let _ = ns_win.makeFirstResponder(Some(&view));
    unsafe {
        let _: bool = msg_send![&*view, acceptsFirstResponder];
        let can_move: bool = msg_send![&*view, mouseDownCanMoveWindow];
        assert!(!can_move);
        let first_mouse: bool = msg_send![&*view, acceptsFirstMouse: None::<&NSEvent>];
        assert!(first_mouse);
        let _: bool = msg_send![&*view, isAccessibilityElement];
        let _: Option<Retained<objc2_foundation::NSArray>> =
            msg_send![&*view, accessibilityChildren];
        let _: Option<Retained<AnyObject>> = msg_send![&*view, accessibilityFocusedUIElement];
        let _: Option<Retained<AnyObject>> =
            msg_send![&*view, accessibilityHitTest: NSPoint::new(10.0, 10.0)];
        let _: () = msg_send![&*view, viewDidChangeEffectiveAppearance];
        let _: () = msg_send![&*view, resetCursorRects];
        mac_win.sync_a11y(app_w.window_mut(wid_w).unwrap());
        let _ = mac_win.drain_a11y_actions();

        mac_win.sync_ime_state(Some(&snap));
        let marked_s = NSString::from_str("ab");
        let marked_obj: &AnyObject = &marked_s;
        let _: () = msg_send![
            &*view,
            setMarkedText: marked_obj,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        mac_win.sync_ime_state(Some(&snap));
        let _: () = msg_send![
            &*view,
            setMarkedText: marked_obj,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        let _: () = msg_send![&*view, doCommandBySelector: objc2::sel!(noop:)];
        let _ = mac_win.drain_inputs();
        let mut actual_r = NSRange::new(0, 0);
        let _: objc2_foundation::NSRect = msg_send![
            &*view,
            firstRectForCharacterRange: NSRange::new(0, 1),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: Option<Retained<NSAttributedString>> = msg_send![
            &*view,
            attributedSubstringForProposedRange: NSRange::new(0, 2),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: Option<Retained<NSAttributedString>> = msg_send![
            &*view,
            attributedSubstringForProposedRange: NSRange::new(0, 2),
            actualRange: std::ptr::null_mut::<NSRange>()
        ];
        let f1_empty = NSString::from_str("");
        let f1_ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            &f1_empty,
            &f1_empty,
            false,
            122,
        )
        .expect("f1 ev");
        let _ = mac_win.handle_ns_event(&f1_ev);
        let ch_a = NSString::from_str("a");
        let ime_kev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            &ch_a,
            &ch_a,
            false,
            0,
        )
        .expect("ime kev");
        assert!(mac_win.handle_ns_event_with(&ime_kev, &mut |_, _| {}));
        assert!(mac_win.handle_ns_event_with(&ime_kev, &mut |v, _| {
            let ins = NSString::from_str("x");
            let _: () = msg_send![
                v,
                insertText: &*ins,
                replacementRange: NSRange::new(NSNotFound as usize, 0)
            ];
        }));
        let snap2 = EditorImeSnapshot {
            editor_id: 2,
            text: String::from("xyz"),
            caret_rect: LogicalRect::new(px(25.0), px(30.0), px(2.0), px(18.0)),
        };
        mac_win.sync_ime_state(Some(&snap2));
        mac_win.sync_ime_state(None);
    }
    let win_num = ns_win.windowNumber();
    let tl_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(14.0, 180.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        1,
        1.0,
    )
    .expect("tl ev");
    let _ = mac_win.handle_ns_event(&tl_ev);
    let drag_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag ev");
    assert!(!mac_win.handle_ns_event(&drag_ev));
    unsafe {
        let _: () = msg_send![&*view, mouseDown: &*drag_ev];
    }
    let drag_zero_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag zero ev");
    assert!(!mac_win.handle_ns_event(&drag_zero_ev));
    unsafe {
        let _: () = msg_send![&*view, mouseDown: &*drag_zero_ev];
    }
    let drag_dbl_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        2,
        1.0,
    )
    .expect("drag dbl ev");
    assert!(!mac_win.handle_ns_event(&drag_dbl_ev));
    let drag_cmd_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::Command,
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag cmd ev");
    let act_count = std::cell::Cell::new(0usize);
    let mut bump_act = |_: &objc2_app_kit::NSWindow| act_count.set(act_count.get() + 1);
    handle_view_mouse_down_with(&ns_win, &drag_zero_ev, None, false, &mut bump_act);
    assert_eq!(act_count.get(), 1);
    handle_view_mouse_down_with(&ns_win, &drag_zero_ev, None, true, &mut bump_act);
    assert_eq!(act_count.get(), 1);
    handle_view_mouse_down_with(
        &ns_win,
        &drag_cmd_ev,
        Some(PendingTitlebarDrag::WindowDrag),
        false,
        &mut bump_act,
    );
    assert_eq!(act_count.get(), 1);
    handle_view_mouse_down_with(
        &ns_win,
        &drag_dbl_ev,
        Some(PendingTitlebarDrag::DoubleClick { resizable: false }),
        true,
        &mut bump_act,
    );
    assert_eq!(act_count.get(), 1);
    let move_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::MouseMoved,
        NSPoint::new(20.0, 20.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("move ev");
    unsafe {
        let _: () = msg_send![&*view, mouseEntered: &*move_ev];
        let _: () = msg_send![&*view, mouseEntered: &*move_ev];
        let _: () = msg_send![&*view, cursorUpdate: &*move_ev];
        let _: () = msg_send![&*view, mouseExited: &*move_ev];
        let _: () = msg_send![&*view, mouseExited: &*move_ev];
    }
    let cg_zero_scroll =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, 0, 0, 0)
            .expect("cg zero scroll");
    let zero_scroll_ev = NSEvent::eventWithCGEvent(&cg_zero_scroll).expect("zero scroll ev");
    let _ = mac_win.handle_ns_event(&zero_scroll_ev);
    for (ty, kc, flags) in [
        (NSEventType::KeyUp, 0u16, NSEventModifierFlags::Command),
        (NSEventType::KeyDown, 0u16, NSEventModifierFlags::Command),
        (NSEventType::KeyDown, 12u16, NSEventModifierFlags::Command),
        (NSEventType::KeyDown, 0u16, NSEventModifierFlags::empty()),
    ] {
        let ch = NSString::from_str("a");
        let kev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            ty,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &ch,
            &ch,
            false,
            kc,
        )
        .expect("kev");
        unsafe {
            let _: bool = msg_send![&*view, performKeyEquivalent: &*kev];
        }
        let _ = mac_win.handle_ns_event(&kev);
    }
    let l_down = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(50.0, 50.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("l down");
    let l_up = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseUp,
        NSPoint::new(50.0, 50.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("l up");
    let _ = mac_win.handle_ns_event(&l_down);
    for btn in [2isize, 3, 4] {
        for ty in [NSEventType::OtherMouseDown, NSEventType::OtherMouseUp] {
            let mev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                ty,
                NSPoint::new(50.0, 50.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                btn,
                1,
                1.0,
            )
            .expect("mev");
            let _ = mac_win.handle_ns_event(&mev);
        }
    }
    let _ = mac_win.handle_ns_event(&l_up);
    for flags in [NSEventModifierFlags::Command, NSEventModifierFlags::empty()] {
        let fev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::FlagsChanged,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &NSString::from_str(""),
            &NSString::from_str(""),
            false,
            55,
        )
        .expect("fev");
        let _ = mac_win.handle_ns_event(&fev);
    }
    let del = ns_win.delegate().expect("window delegate");
    let notif = unsafe {
        objc2_foundation::NSNotification::notificationWithName_object(
            objc2_foundation::ns_string!("KytrixTestNotif"),
            Some(&ns_win),
        )
    };
    let notif_none = unsafe {
        objc2_foundation::NSNotification::notificationWithName_object(
            objc2_foundation::ns_string!("KytrixTestNotifNone"),
            None::<&AnyObject>,
        )
    };
    unsafe {
        let _: () = msg_send![&*del, windowWillStartLiveResize: &*notif];
        assert!(mac_win.is_in_modal_loop());
        let _: () = msg_send![&*del, windowDidResize: &*notif];
        let _: () = msg_send![&*del, windowDidResize: &*notif_none];
        assert!(mac_win.pending_geometry().is_some());
        let _: () = msg_send![&*del, windowDidChangeBackingProperties: &*notif];
        let _: () = msg_send![&*del, windowDidChangeBackingProperties: &*notif_none];
        let _: () = msg_send![&*del, windowDidChangeScreen: &*notif];
        let _: () = msg_send![&*del, windowDidChangeScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidMiniaturize: &*notif];
        let _: () = msg_send![&*del, windowDidDeminiaturize: &*notif];
        let _: () = msg_send![&*del, windowDidEnterFullScreen: &*notif];
        let _: () = msg_send![&*del, windowDidEnterFullScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidExitFullScreen: &*notif];
        let _: () = msg_send![&*del, windowDidExitFullScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidBecomeKey: &*notif];
        let _ = mac_win.handle_ns_event(&l_down);
        mac_win.sync_ime_state(Some(&snap));
        let marked_s2 = NSString::from_str("xy");
        let marked_obj2: &AnyObject = &marked_s2;
        let _: () = msg_send![
            &*view,
            setMarkedText: marked_obj2,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        let _: () = msg_send![&*del, windowDidResignKey: &*notif];
        let _: () = msg_send![&*del, windowDidEndLiveResize: &*notif];
        let close_ret: bool = msg_send![&*del, windowShouldClose: &*ns_win];
        assert!(!close_ret);
        assert!(mac_win.close_requested());
    }
    let _ = mac_win.drain_inputs();
    ns_win.setContentView(None);
    unsafe {
        let _: () = msg_send![&*view, mouseDown: &*drag_zero_ev];
    }
    ns_win.setContentView(Some(&view));
    mac_win.close();
    mac_win.drop_with(None);
    drop(mac_win);

    let non_res_cfg = WindowConfig {
        title: String::from("mac-seams-nr"),
        resizable: false,
        borderless_chrome: false,
        ..cfg
    };
    let mut non_res_win = MacOsWindow::create(&non_res_cfg, Dispatcher::new()).expect("non res");
    non_res_win.reveal_after_first_present_with(&|_| false);
    let nr_ns_win = find_kytrix_window(&app, &non_res_cfg.title);
    let nr_del = nr_ns_win.delegate().expect("nr del");
    let nr_notif = unsafe {
        objc2_foundation::NSNotification::notificationWithName_object(
            objc2_foundation::ns_string!("KytrixNrNotif"),
            Some(&nr_ns_win),
        )
    };
    unsafe {
        let _: () = msg_send![&*nr_del, windowDidChangeScreen: &*nr_notif];
    }
    non_res_win.toggle_maximize();

    let modal_ev = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("modal ev");
    fn noop_win_step(_: &mut MacOsWindow) {}
    let mut sent_modal_ev = false;
    assert!(ev_loop.pump_events_with_modal_with(
        &mut non_res_win,
        Arc::new(AtomicBool::new(true)),
        &mut |_, _| false,
        &mut noop_win_step,
        &mut |_| {
            if sent_modal_ev {
                None
            } else {
                sent_modal_ev = true;
                Some(Retained::clone(&modal_ev))
            }
        },
        &mut default_modal_observer,
        &mut |_, _, guard| {
            let g = guard.expect("guard");
            unsafe {
                call_modal_observer_raw(g.slot_ptr());
            }
        },
    ));
    drop(non_res_win);
}

#[test]
fn macos_host_run_desktop_display_link_and_modal_commands() {
    let _isolation = HostIsolationGuard::enter();
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let ev_loop = MacOsEventLoop::new(Dispatcher::new()).expect("event loop");
    let cfg = sample_window_config("mac-host");
    let mut app_w = App::new();
    let wid_w = app_w.create_window("a11y", cfg.size, ScaleFactor::ONE);

    fn ok_modal_step(_: &mut dyn PlatformHost) -> Result<(), EngineError> {
        Ok(())
    }
    let mut mh = MacOsHost::create(&cfg).expect("mh");
    let _ = mh.window_mut();
    {
        let wh = mh.window_host_mut();
        assert!(wh.uses_macos_chrome());
        assert!(wh.macos_traffic_light_inset() >= MACOS_TRAFFIC_LIGHT_INSET_LEFT);
        let _ = wh.dispatcher();
    }
    assert!(mh.macos_traffic_light_inset() >= MACOS_TRAFFIC_LIGHT_INSET_LEFT);
    assert!(mh.pump_with(&mut |_, _| true));
    assert!(!mh.pump_with(&mut |_, _| false));
    let app_def_1 = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def 1");
    app.postEvent_atStart(&app_def_1, false);
    assert!(mh.pump());
    let app_def_2 = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def 2");
    app.postEvent_atStart(&app_def_2, false);
    assert!(ev_loop.pump_events(&mut |_| false));
    let app_def_3 = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def 3");
    app.postEvent_atStart(&app_def_3, false);
    assert!(ev_loop.pump_events(&mut |_| true));
    let _ = mh.pump_with_modal_step(&mut ok_modal_step);
    mh.window_mut().set_in_modal_loop(true);
    let mut mh_sent_ok = false;
    assert!(
        mh.pump_with_modal_step_with(
            &mut ok_modal_step,
            &mut |_| {
                if mh_sent_ok {
                    None
                } else {
                    mh_sent_ok = true;
                    Some(Retained::clone(&app_def_3))
                }
            },
            &mut default_modal_observer,
            &mut |_, _, guard| {
                let g = guard.expect("guard");
                unsafe {
                    call_modal_observer_raw(g.slot_ptr());
                }
            },
        )
        .is_ok()
    );
    let mut mh_sent_err = false;
    assert!(
        mh.pump_with_modal_step_with(
            &mut |_| Err(EngineError::Platform(PlatformError::Init(
                "modal step err".into()
            ))),
            &mut |_| {
                if mh_sent_err {
                    None
                } else {
                    mh_sent_err = true;
                    Some(Retained::clone(&app_def_3))
                }
            },
            &mut default_modal_observer,
            &mut |_, _, guard| {
                let g = guard.expect("guard");
                unsafe {
                    call_modal_observer_raw(g.slot_ptr());
                    call_modal_observer_raw(g.slot_ptr());
                }
            },
        )
        .is_err()
    );
    mh.window_mut().set_in_modal_loop(false);
    let dl_slot = mh.window().display_link_slot();
    assert!(!dl_slot.is_attached());
    mh.wait_for_next_frame_with_visibility(true, 1.0, &|_| false);
    assert!(!dl_slot.is_attached());
    mh.wait_for_next_frame_with_visibility(true, 1.0, &|_| true);
    assert!(dl_slot.is_attached());
    let dl_ctx = crate::render::metal::device::acquire_shared_context(
        crate::render::capacity::BackendMode::Auto,
    )
    .expect("metal ctx");
    let mut dl_pres = crate::render::metal::presenter::MetalPresenter::new(
        &dl_ctx,
        mh.window().metal_layer(),
        128,
        128,
        2.0,
        Some(Arc::clone(&dl_slot)),
    )
    .expect("dl presenter");
    dl_slot.clear();
    assert!(dl_pres.acquire().is_none());
    mh.wait_for_next_frame_with_visibility(false, 1.0, &|_| false);
    assert!(dl_pres.acquire().is_none());
    drop(dl_pres);
    drop(mh);
    assert!(!dl_slot.is_attached());

    struct EmptyDel;
    impl WindowDelegate for EmptyDel {
        fn mount(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {}
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            false
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }
    {
        let mut ed = EmptyDel;
        let mut tmp_rt = ReactiveRuntime::new();
        let w_tmp = app_w.window_mut(wid_w).unwrap();
        let _ = ed.handle_input(w_tmp, &mut tmp_rt, &InputKind::PointerLeave);
        let _ = ed.tick(w_tmp, &mut tmp_rt, 0.0);
        let _ = ed.chrome_regions(w_tmp);
        let _ = ed.current_cursor();
        ed.set_maximized(false);
        let _ = ed.drain_host_commands();
        ed.shutdown();
    }
    fn fail_render_backend(
        _: Retained<CAMetalLayer>,
        _: LogicalSize,
        _: ScaleFactor,
        _: std::sync::Arc<crate::render::metal::presenter::DisplayLinkDrawableSlot>,
    ) -> Result<crate::render::metal::renderer::MetalRenderer, RenderError> {
        Err(RenderError::NoAdapter)
    }
    assert!(
        run_desktop_with(
            cfg.clone(),
            &mut EmptyDel,
            &mut |_| Err(PlatformError::Init("host err".into())),
            &mut fail_render_backend,
        )
        .is_err()
    );
    assert!(
        run_desktop_with(
            cfg,
            &mut EmptyDel,
            &mut MacOsHost::create,
            &mut fail_render_backend,
        )
        .is_err()
    );
}
