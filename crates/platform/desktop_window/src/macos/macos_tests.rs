use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, NodeId as AkNodeId, TreeId,
};
use objc2::{AnyThread, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSEventModifierFlags, NSEventPhase, NSImage, NSUnderlineColorAttributeName, NSUnderlineStyle,
    NSUnderlineStyleAttributeName,
};
use objc2_core_foundation::{CFRunLoop, CFRunLoopRunResult};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSNotFound, NSNumber, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};
use parking_lot::Mutex;
use smallvec::SmallVec;

use super::{
    a11y::{
        DeferredActivation, QueuedActionHandler, raise_events, retain_autoreleased_array,
        retain_autoreleased_object, to_accesskit_point,
    },
    chrome::{
        MACOS_TRAFFIC_LIGHT_INSET_LEFT, TitlebarAncestorMetrics, TitlebarDoubleClickAction,
        TrafficLightButtonMetrics, canvas_background_rgb, compute_centered_delta_x,
        compute_centered_origin_y, compute_traffic_light_inset_for_span,
        compute_traffic_light_inset_left, flip_cocoa_y, flip_rect_to_cocoa, is_in_drag_region,
        measure_window_traffic_light_inset_left_with, measure_window_traffic_light_min_x_with,
        plan_traffic_light_layout, resolve_titlebar_double_click_action,
        system_titlebar_double_click_action,
    },
    cursor::{cursor_pixel_size, cursor_source},
    event_loop::{
        MacOsEventLoop, ModalObserverGuard, acquire_main_run_loop_with, call_modal_observer_raw,
        compute_elapsed_from_target_presentation_ms, compute_jit_sample_hold_ms, hold_run_loop_ms,
        noop_wake_perform, replace_activation_policy, run_loop_result_timed_out,
        run_loop_until_with, stealth_activation_policy,
    },
    ime::{
        MacOsImeAction, MacOsImeState, classify_underline_clause_kind, extract_ns_text_and_clauses,
        is_system_menu_equivalent, normalize_replacement_range, record_command_held_key,
        release_command_held_keys, should_bypass_interpret_key_events, translate_command_selector,
        translate_macos_keycode, translate_macos_modifiers, utf16_to_byte,
    },
    stealth::MacOsStealthGuard,
    window::{
        DisplayLinkDrawableSlot, MacOsWindow, appearance_from_dark, diff_modifier_flags,
        is_on_traffic_light_button_with, is_system_dark_mode, refresh_rate_from_hz,
        stealth_window_origin, translate_other_mouse_button, translate_scroll_phase,
    },
    window_ffi::{default_activation_policy, default_window_origin},
};
use crate::types::{
    Appearance, ChromeLayout, CursorKind, Dispatcher, EditorImeSnapshot, ImeClauseKind, ImeEvent,
    KeyCode, KeyState, Modifiers, PointF, PointerButton, RectF, ScrollPhase, SizeF, WindowConfig,
    WindowEvent,
};

fn sample_ime_snapshot() -> EditorImeSnapshot {
    EditorImeSnapshot {
        editor_id: 1,
        text: String::from("abc"),
        caret_rect: RectF::new(20.0, 30.0, 2.0, 18.0),
    }
}

#[test]
fn macos_chrome_double_click_drag_region_and_traffic_light_layout() {
    let _stealth = MacOsStealthGuard::enter();
    let _nested = MacOsStealthGuard::enter();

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
        PointF::new(20.0, 15.0),
        1.0,
        &chrome_rects
    ));
    assert!(!is_in_drag_region(
        PointF::new(200.0, 15.0),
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
        PointF::new(10.0, 10.0),
        1.0,
        &chrome_fallback
    ));
    assert!(is_in_drag_region(
        PointF::new(100.0, 10.0),
        1.0,
        &chrome_fallback
    ));
    assert_eq!(flip_cocoa_y(10.0, 100.0), 90.0);
    assert_eq!(
        flip_rect_to_cocoa(5.0, 10.0, 20.0, 12.0, SizeF::new(100.0, 80.0)),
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
fn macos_cursor_pixel_format_and_event_loop_hold() {
    let _stealth = MacOsStealthGuard::enter();

    assert_eq!(cursor_pixel_size(1.0), 24);
    assert_eq!(cursor_pixel_size(2.0), 48);
    assert_eq!(cursor_pixel_size(3.0), 72);
    assert_eq!(cursor_pixel_size(f32::NAN), 24);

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
    assert!(!run_loop_result_timed_out(CFRunLoopRunResult::Stopped));
    assert!(
        std::thread::spawn(|| MacOsEventLoop::new(Dispatcher::new()).is_err())
            .join()
            .unwrap()
    );
}

#[test]
fn macos_ime_state_selectors_keycodes_and_a11y_point() {
    let _stealth = MacOsStealthGuard::enter();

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
        ime.character_index_for_point_in_view(PointF::new(0.0, 0.0)),
        NSNotFound as usize
    );
    let snap = sample_ime_snapshot();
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
        WindowEvent::Ime(ImeEvent::Preedit(_))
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
        ime.character_index_for_point_in_view(PointF::new(5.0, 35.0)),
        0
    );
    assert_eq!(
        ime.character_index_for_point_in_view(PointF::new(40.0, 35.0)),
        5
    );
    assert_eq!(
        ime.character_index_for_point_in_view(PointF::new(40.0, 100.0)),
        NSNotFound as usize
    );
    assert!(matches!(ime.discard_marked_text(), Some(ImeEvent::Cancel)));
    assert_eq!(
        ime.character_index_for_point_in_view(PointF::new(5.0, 35.0)),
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
    let _ = ime.candidate_rect_cocoa(SizeF::new(200.0, 200.0));
    let snap2 = EditorImeSnapshot {
        editor_id: 2,
        text: String::from("xyz"),
        caret_rect: RectF::new(25.0, 30.0, 2.0, 18.0),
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
    let _stealth = MacOsStealthGuard::enter();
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
    run_loop_until_with(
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
fn macos_non_appkit_unit_seams_and_slot() {
    let _stealth = MacOsStealthGuard::enter();

    for c in [
        CursorKind::Default,
        CursorKind::Pointer,
        CursorKind::Text,
        CursorKind::Grab,
        CursorKind::Grabbing,
        CursorKind::ResizeNwse,
        CursorKind::ResizeNesw,
        CursorKind::ResizeNs,
        CursorKind::ResizeEw,
        CursorKind::Crosshair,
        CursorKind::Move,
        CursorKind::NotAllowed,
        CursorKind::RowResize,
    ] {
        let _ = cursor_source(c);
    }

    let slot = DisplayLinkDrawableSlot::new();
    assert!(!slot.is_attached());
    slot.set_attached(true);
    assert!(slot.is_attached());
    assert!(slot.take().is_none());
    assert!(slot.take_raw().is_none());
    assert!(!slot.has_pending());
    assert!(slot.target_presentation_s().is_none());
    slot.clear();

    assert_eq!(refresh_rate_from_hz(f64::NAN), 60.0);
    assert_eq!(refresh_rate_from_hz(120.0), 120.0);
    assert_eq!(appearance_from_dark(true), Appearance::Dark);
    assert_eq!(appearance_from_dark(false), Appearance::Light);
    assert!(is_system_dark_mode());
    assert!(!is_on_traffic_light_button_with(
        NSPoint::new(10.0, 10.0),
        &mut |_| None,
    ));
    assert!(!is_on_traffic_light_button_with(
        NSPoint::new(100.0, 100.0),
        &mut |_| Some(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(12.0, 12.0),
        )),
    ));
    assert!(is_on_traffic_light_button_with(
        NSPoint::new(15.0, 15.0),
        &mut |_| Some(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(12.0, 12.0),
        )),
    ));

    assert_eq!(
        translate_scroll_phase(NSEventPhase::Began, NSEventPhase::None),
        ScrollPhase::Begin
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Ended, NSEventPhase::None),
        ScrollPhase::End
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Changed, NSEventPhase::None),
        ScrollPhase::Update
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::None, NSEventPhase::Changed),
        ScrollPhase::Momentum
    );
    assert_eq!(translate_other_mouse_button(2).0, PointerButton::Middle);
    assert_eq!(translate_other_mouse_button(3).0, PointerButton::Back);
    assert_eq!(translate_other_mouse_button(4).0, PointerButton::Forward);
    assert_eq!(translate_other_mouse_button(6).0, PointerButton::Other(6));
    assert_eq!(
        diff_modifier_flags(Modifiers::empty(), Modifiers::SHIFT, 60)[0],
        (KeyCode::ShiftRight, KeyState::Down)
    );
    assert_eq!(
        diff_modifier_flags(Modifiers::CTRL, Modifiers::empty(), 62)[0],
        (KeyCode::ControlRight, KeyState::Up)
    );
    assert_eq!(
        diff_modifier_flags(Modifiers::empty(), Modifiers::ALT, 61)[0],
        (KeyCode::AltRight, KeyState::Down)
    );
    assert_eq!(
        diff_modifier_flags(Modifiers::empty(), Modifiers::META, 54)[0],
        (KeyCode::MetaRight, KeyState::Down)
    );

    assert!(MacOsEventLoop::new(Dispatcher::new()).is_err());
    assert!(MacOsWindow::create(&WindowConfig::default(), Dispatcher::new()).is_err());

    let disp = Dispatcher::new();
    let activated = Arc::new(AtomicBool::new(false));
    let mut deferred = DeferredActivation {
        activated: Arc::clone(&activated),
        dispatcher: disp,
    };
    assert!(deferred.request_initial_tree().is_none());
    assert!(activated.load(Ordering::SeqCst));

    let q_disp = Dispatcher::new();
    let mut q_handler = QueuedActionHandler {
        queue: Arc::new(Mutex::new(Vec::new())),
        dispatcher: q_disp,
    };
    q_handler.do_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: AkNodeId(1),
        data: None,
    });
    assert_eq!(q_handler.queue.lock().len(), 1);
    let ak_pt = to_accesskit_point(NSPoint::new(3.0, 4.0));
    assert_eq!(ak_pt.x, 3.0);
    assert_eq!(ak_pt.y, 4.0);
    raise_events(None);
    unsafe {
        assert!(retain_autoreleased_array(std::ptr::null_mut()).is_none());
        assert!(retain_autoreleased_object(std::ptr::null_mut()).is_none());
    }

    let rl = CFRunLoop::current().expect("current run loop");
    let modal_flag = Arc::new(AtomicBool::new(true));
    let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let steps_cb = Arc::clone(&steps);
    let mut step_fn = move || {
        steps_cb.fetch_add(1, Ordering::SeqCst);
    };
    let mut guard = ModalObserverGuard::enter(
        &rl,
        Arc::clone(&modal_flag),
        &raw mut step_fn as *mut dyn FnMut(),
    )
    .expect("modal observer");
    unsafe {
        call_modal_observer_raw(std::ptr::null_mut());
        call_modal_observer_raw(guard.slot_ptr());
        modal_flag.store(false, Ordering::SeqCst);
        call_modal_observer_raw(guard.slot_ptr());
    }
    assert_eq!(steps.load(Ordering::SeqCst), 1);
    guard.deactivate();
    drop(guard);
}

#[test]
fn macos_stealth_guard_non_lifo_drop_preserves_hooks_until_last_drop() {
    let g1 = MacOsStealthGuard::enter();
    let g2 = MacOsStealthGuard::enter();
    assert!(MacOsStealthGuard::is_locked());
    assert_eq!(MacOsStealthGuard::depth(), 2);
    assert!(MacOsStealthGuard::has_active_hooks());
    assert!(std::ptr::fn_addr_eq(
        replace_activation_policy(stealth_activation_policy),
        stealth_activation_policy as fn() -> objc2_app_kit::NSApplicationActivationPolicy,
    ));

    drop(g1);
    assert!(MacOsStealthGuard::is_locked());
    assert_eq!(MacOsStealthGuard::depth(), 1);
    assert!(MacOsStealthGuard::has_active_hooks());
    assert!(std::ptr::fn_addr_eq(
        replace_activation_policy(stealth_activation_policy),
        stealth_activation_policy as fn() -> objc2_app_kit::NSApplicationActivationPolicy,
    ));

    drop(g2);
    assert_eq!(MacOsStealthGuard::depth(), 0);
    assert!(!MacOsStealthGuard::has_active_hooks());
    let g3 = MacOsStealthGuard::enter();
    assert!(MacOsStealthGuard::prev_activation_policy_was_default());
    drop(g3);
}
