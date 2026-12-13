use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, NodeId as A11yNodeId, TreeId,
};
use objc2::runtime::NSObject;
use objc2_app_kit::{NSEventModifierFlags, NSEventPhase};
use objc2_foundation::{NSAttributedString, NSString};
use parking_lot::Mutex;

use crate::{
    event::{EditorImeSnapshot, ImeEvent, InputKind, Modifiers, ScrollDelta, ScrollPhase},
    math::{LogicalPoint, LogicalRect, LogicalSize, px},
    platform::{
        host::{open_external_url, open_external_url_cmd, replace_url_opener, spawn_detached},
        macos::{
            a11y::{DeferredActivation, QueuedActionHandler},
            chrome::{
                MACOS_TRAFFIC_LIGHT_INSET_LEFT, flip_cocoa_y, flip_rect_to_cocoa, is_in_drag_region,
            },
            clipboard::{MacOsClipboard, PasteboardOps, clipboard_get_text, clipboard_set_text},
            event_loop::MacOsEventLoop,
            ime::{
                MacOsImeAction, MacOsImeState, extract_ns_text, translate_command_selector,
                utf16_to_byte,
            },
            window::{
                MacOsHost, MacOsWindow, translate_macos_keycode, translate_macos_modifiers,
                translate_scroll_phase,
            },
        },
        scroll::normalize_macos_wheel,
        types::{ChromeLayout, Clipboard},
    },
    runtime::types::{Dispatcher, WindowConfig},
};

struct MockPasteboard {
    text: Mutex<Option<String>>,
    fail_write: bool,
}

impl PasteboardOps for MockPasteboard {
    fn read_string(&self) -> Option<String> {
        self.text.lock().clone()
    }
    fn write_string(&self, text: &str) -> bool {
        if self.fail_write {
            return false;
        }
        *self.text.lock() = Some(text.to_owned());
        true
    }
}

#[test]
fn macos_host_chrome_clipboard_ime_and_translation_helpers() {
    let (prog, args) = open_external_url_cmd("https://kytrix.io");
    assert_eq!(prog, "open");
    assert_eq!(args, vec!["https://kytrix.io"]);

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn fake_open(_: &str, _: &[&str]) {
        CALLS.fetch_add(1, Ordering::SeqCst);
    }
    let prev = replace_url_opener(fake_open);
    open_external_url("https://kytrix.io");
    let _ = replace_url_opener(prev);
    assert!(CALLS.load(Ordering::SeqCst) >= 1);
    spawn_detached("/nonexistent-kytrix-bin-path", &[]);

    assert_eq!(MACOS_TRAFFIC_LIGHT_INSET_LEFT, 78.0);
    let chrome = ChromeLayout {
        titlebar_height: 36,
        resize_border: 6,
        maximize_button_rect: None,
        drag_rects: vec![[80, 0, 200, 32], [0, 0, 0, 10]],
    };
    assert!(is_in_drag_region(
        LogicalPoint::new(px(120.0), px(10.0)),
        1.0,
        &chrome
    ));
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(20.0), px(10.0)),
        1.0,
        &chrome
    ));
    let fallback_chrome = ChromeLayout {
        titlebar_height: 36,
        resize_border: 6,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    };
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(20.0), px(10.0)),
        1.0,
        &fallback_chrome
    ));
    assert!(is_in_drag_region(
        LogicalPoint::new(px(100.0), px(10.0)),
        1.0,
        &fallback_chrome
    ));
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(100.0), px(50.0)),
        1.0,
        &fallback_chrome
    ));
    assert_eq!(flip_cocoa_y(10.0, 100.0), 90.0);
    assert_eq!(flip_cocoa_y(200.0, 100.0), 0.0);
    let r = flip_rect_to_cocoa(
        10.0,
        20.0,
        30.0,
        15.0,
        LogicalSize::new(px(200.0), px(100.0)),
    );
    assert_eq!(r, (10.0, 65.0, 30.0, 15.0));

    let mock_ok = MockPasteboard {
        text: Mutex::new(None),
        fail_write: false,
    };
    assert!(clipboard_get_text(&mock_ok).is_err());
    clipboard_set_text(&mock_ok, "hello").unwrap();
    assert_eq!(clipboard_get_text(&mock_ok).unwrap(), "hello");
    let mock_fail = MockPasteboard {
        text: Mutex::new(None),
        fail_write: true,
    };
    assert!(clipboard_set_text(&mock_fail, "x").is_err());
    let mut real_cb = MacOsClipboard::new();
    let _ = real_cb.set_text("kytrix-macos-clip");
    let _ = real_cb.get_text();

    assert_eq!(utf16_to_byte("a🔥b", 0), 0);
    assert_eq!(utf16_to_byte("a🔥b", 1), 1);
    assert_eq!(utf16_to_byte("a🔥b", 3), 5);
    assert_eq!(utf16_to_byte("a🔥b", 99), 6);

    let mut ime = MacOsImeState::default();
    assert!(!ime.has_marked_text());
    assert!(ime.marked_range_utf16().is_none());
    let snap = EditorImeSnapshot {
        editor_id: 7,
        text: "abc".into(),
        caret_rect: LogicalRect::new(px(10.0), px(12.0), px(2.0), px(16.0)),
    };
    assert!(ime.sync_snapshot(Some(&snap)));
    assert!(!ime.sync_snapshot(Some(&snap)));
    assert_eq!(
        ime.candidate_rect_cocoa(LogicalSize::new(px(200.0), px(100.0))),
        (10.0, 72.0, 2.0, 16.0)
    );
    assert!(matches!(
        ime.apply_action(MacOsImeAction::SetMarkedText {
            text: "你好".into(),
            sel_loc_utf16: 1,
            sel_len_utf16: 1,
        }),
        Some(InputKind::Ime(ImeEvent::Preedit(_)))
    ));
    assert!(ime.has_marked_text());
    assert_eq!(ime.marked_range_utf16(), Some((0, 2)));
    assert!(matches!(
        ime.apply_action(MacOsImeAction::SetMarkedText {
            text: String::new(),
            sel_loc_utf16: 0,
            sel_len_utf16: 0,
        }),
        Some(InputKind::Ime(ImeEvent::Preedit(_)))
    ));
    assert!(matches!(
        ime.apply_action(MacOsImeAction::UnmarkText),
        Some(InputKind::Ime(ImeEvent::Cancel))
    ));
    assert!(matches!(
        ime.apply_action(MacOsImeAction::InsertText("世界".into())),
        Some(InputKind::Ime(ImeEvent::Commit { .. }))
    ));
    for sel in [
        "deleteBackward:",
        "deleteBackwardByDecomposingPreviousCharacter:",
        "deleteForward:",
        "insertNewline:",
        "insertNewlineIgnoringFieldEditor:",
        "insertTab:",
        "insertBacktab:",
        "cancelOperation:",
        "moveLeft:",
        "moveLeftAndModifySelection:",
        "moveRight:",
        "moveRightAndModifySelection:",
        "moveUp:",
        "moveUpAndModifySelection:",
        "moveDown:",
        "moveDownAndModifySelection:",
        "moveToBeginningOfLine:",
        "moveToBeginningOfDocument:",
        "moveToEndOfLine:",
        "moveToEndOfDocument:",
        "pageUp:",
        "pageDown:",
    ] {
        assert!(translate_command_selector(sel, Modifiers::empty()).is_some());
    }
    assert!(
        ime.apply_action(MacOsImeAction::CommandSelector {
            selector: "moveLeft:".into(),
            modifiers: Modifiers::empty(),
        })
        .is_some()
    );
    assert!(translate_command_selector("noop:", Modifiers::empty()).is_none());
    assert!(ime.sync_snapshot(None));
    assert_eq!(
        ime.candidate_rect_cocoa(LogicalSize::new(px(200.0), px(100.0))),
        (0.0, 99.0, 1.0, 1.0)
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
        translate_macos_modifiers(NSEventModifierFlags::empty()),
        Modifiers::empty()
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::None, NSEventPhase::Changed),
        ScrollPhase::Momentum
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Began, NSEventPhase::None),
        ScrollPhase::Begin
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Ended, NSEventPhase::None),
        ScrollPhase::End
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Cancelled, NSEventPhase::None),
        ScrollPhase::End
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Changed, NSEventPhase::None),
        ScrollPhase::Update
    );
    assert_eq!(
        normalize_macos_wheel(true, 0.0, -12.0),
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(12.0))))
    );
    assert_eq!(
        normalize_macos_wheel(false, 0.0, -3.0),
        Some(ScrollDelta::Lines { x: 0.0, y: 3.0 })
    );
    assert_eq!(
        normalize_macos_wheel(false, 2.0, 0.0),
        Some(ScrollDelta::Lines { x: -2.0, y: 0.0 })
    );
    for code in 0u16..=130u16 {
        let _ = translate_macos_keycode(code);
    }

    let disp = Dispatcher::new();
    let activated = Arc::new(AtomicBool::new(false));
    let mut act = DeferredActivation {
        activated: Arc::clone(&activated),
        dispatcher: disp.clone(),
    };
    assert!(act.request_initial_tree().is_none());
    assert!(activated.load(Ordering::SeqCst));
    let queue = Arc::new(Mutex::new(Vec::new()));
    let mut qh = QueuedActionHandler {
        queue: Arc::clone(&queue),
        dispatcher: disp,
    };
    qh.do_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: A11yNodeId(1),
        data: None,
    });
    assert_eq!(queue.lock().len(), 1);
}

#[test]
fn macos_off_main_thread_and_ns_text_extraction() {
    let off_thread = std::thread::spawn(|| {
        let disp = Dispatcher::new();
        assert!(MacOsEventLoop::new(disp.clone()).is_err());
        assert!(MacOsWindow::create(&WindowConfig::default(), disp).is_err());
        assert!(MacOsHost::create(&WindowConfig::default()).is_err());
    });
    off_thread.join().unwrap();

    let ns_plain = NSString::from_str("hello");
    let ns_attr = NSAttributedString::from_nsstring(&ns_plain);
    let ns_other = NSObject::new();
    assert_eq!(extract_ns_text(&ns_plain), "hello");
    assert_eq!(extract_ns_text(&ns_attr), "hello");
    assert_eq!(extract_ns_text(&ns_other), "");
}
