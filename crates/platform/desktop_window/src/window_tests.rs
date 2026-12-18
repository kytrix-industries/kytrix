use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use smol_str::SmolStr;

use crate::{
    error::WindowError,
    scroll::{
        WIN32_DEFAULT_WHEEL_CHARS, WIN32_DEFAULT_WHEEL_LINES, WIN32_WHEEL_DELTA,
        WIN32_WHEEL_PAGESCROLL, normalize_macos_wheel, normalize_wayland_axis,
        normalize_win32_wheel,
    },
    types::{
        Appearance, ChromeLayout, CursorBitmap, CursorKind, Dispatcher, EditorImeSnapshot,
        ImeClause, ImeClauseKind, ImeEvent, ImePreedit, KeyCode, KeyState, MacOsSurfaceHandle,
        Modifiers, PointF, PointerButton, RectF, ScrollDelta, ScrollPhase, SizeF,
        WaylandSurfaceHandle, Win32SurfaceHandle, WindowConfig, WindowEvent, normalize_scale,
    },
};

#[test]
fn window_error_display_and_equality() {
    let init = WindowError::Init(SmolStr::new_inline("init err"));
    let create = WindowError::WindowCreate(SmolStr::new_inline("create err"));
    assert_eq!(init.clone(), init);
    assert_ne!(init, create);
    assert!(init.to_string().contains("init err"));
    assert!(create.to_string().contains("create err"));
}

#[test]
fn geometry_and_scale_helpers() {
    assert_eq!(PointF::ZERO, PointF::new(0.0, 0.0));
    assert_eq!(SizeF::ZERO, SizeF::new(0.0, 0.0));
    assert_eq!(RectF::ZERO, RectF::new(0.0, 0.0, 0.0, 0.0));
    let r = RectF::new(1.0, 2.0, 3.0, 4.0);
    assert_eq!(r.origin, PointF::new(1.0, 2.0));
    assert_eq!(r.size, SizeF::new(3.0, 4.0));

    assert_eq!(normalize_scale(1.5), 1.5);
    assert_eq!(normalize_scale(0.05), 0.25);
    assert_eq!(normalize_scale(32.0), 16.0);
    assert_eq!(normalize_scale(0.0), 1.0);
    assert_eq!(normalize_scale(-2.0), 1.0);
    assert_eq!(normalize_scale(f32::NAN), 1.0);
    assert_eq!(normalize_scale(f32::INFINITY), 1.0);

    let cfg = WindowConfig::default();
    assert_eq!(cfg.title, "kytrix");
    assert_eq!(cfg.size, SizeF::new(1280.0, 800.0));
    assert!(cfg.resizable);
    assert!(cfg.dark_mode);
    let chrome = ChromeLayout::default();
    assert_eq!(chrome.titlebar_height, 0);
    assert_eq!(CursorKind::default(), CursorKind::Default);
}

#[test]
fn dispatcher_post_wake_and_run_pending() {
    let disp = Dispatcher::new();
    assert!(!disp.has_pending());

    let wake_count = Arc::new(AtomicUsize::new(0));
    let ran_count = Arc::new(AtomicUsize::new(0));

    disp.wake();
    let wake_count_cb = Arc::clone(&wake_count);
    disp.attach_waker(Arc::new(move || {
        wake_count_cb.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);

    let ran_cb = Arc::clone(&ran_count);
    disp.post(move || {
        ran_cb.fetch_add(1, Ordering::SeqCst);
    });
    assert!(disp.has_pending());
    assert_eq!(wake_count.load(Ordering::SeqCst), 2);
    assert_eq!(disp.run_pending(), 1);
    assert!(!disp.has_pending());
    assert_eq!(ran_count.load(Ordering::SeqCst), 1);

    disp.detach_waker();
    disp.wake();
    assert_eq!(wake_count.load(Ordering::SeqCst), 2);

    let fresh_disp = Dispatcher::new();
    let fresh_count = Arc::new(AtomicUsize::new(0));
    let fresh_cb = Arc::clone(&fresh_count);
    fresh_disp.attach_waker(Arc::new(move || {
        fresh_cb.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(fresh_count.load(Ordering::SeqCst), 0);
    fresh_disp.wake();
    assert_eq!(fresh_count.load(Ordering::SeqCst), 1);
}

#[test]
fn modifiers_surface_handles_and_event_types() {
    let empty = Modifiers::empty();
    let ctrl = Modifiers::CTRL;
    let meta = Modifiers::META;
    assert!(!empty.primary_command());
    if cfg!(target_os = "macos") {
        assert!(meta.primary_command());
        assert!(!ctrl.primary_command());
    } else {
        assert!(ctrl.primary_command());
        assert!(!meta.primary_command());
    }

    let bmp = CursorBitmap {
        width: 1,
        height: 1,
        hotspot_x: 0.0,
        hotspot_y: 0.0,
        rgba_premul: vec![0, 0, 0, 0],
    };
    assert_eq!(bmp.rgba_premul.len(), 4);

    let preedit = ImePreedit {
        text: SmolStr::new_inline("ab"),
        cursor: Some(1..2),
        clauses: smallvec::smallvec![ImeClause {
            range: 0..2,
            kind: ImeClauseKind::Target,
        }],
        replace_range: None,
    };
    let ev = WindowEvent::Ime(ImeEvent::Preedit(Box::new(preedit)));
    assert!(matches!(ev, WindowEvent::Ime(ImeEvent::Preedit(_))));

    let snap = EditorImeSnapshot {
        editor_id: 7,
        text: String::from("hi"),
        caret_rect: RectF::new(1.0, 2.0, 3.0, 4.0),
    };
    assert_eq!(snap.editor_id, 7);

    let key_ev = WindowEvent::Key {
        code: KeyCode::KeyA,
        state: KeyState::Down,
        repeat: false,
        text: Some(SmolStr::new_inline("a")),
        modifiers: Modifiers::SHIFT,
    };
    let scroll_ev = WindowEvent::Scroll {
        position: PointF::ZERO,
        delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    };
    let btn_ev = WindowEvent::PointerDown {
        position: PointF::ZERO,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    };
    let app_ev = WindowEvent::AppearanceChanged(Appearance::Dark);
    assert!(matches!(key_ev, WindowEvent::Key { .. }));
    assert!(matches!(scroll_ev, WindowEvent::Scroll { .. }));
    assert!(matches!(btn_ev, WindowEvent::PointerDown { .. }));
    assert!(matches!(
        app_ev,
        WindowEvent::AppearanceChanged(Appearance::Dark)
    ));

    fn noop_flush() {}
    let win32_handle = Win32SurfaceHandle {
        hwnd: 1,
        flush_first_reveal: noop_flush,
    };
    assert_eq!(win32_handle.hwnd, 1);

    let mut dummy = 1u8;
    let non_null = NonNull::new((&raw mut dummy).cast::<c_void>()).expect("non-null");
    let macos_handle = MacOsSurfaceHandle {
        layer_ptr: non_null,
        display_link_attached: Arc::new(AtomicBool::new(false)),
        take_drawable: Arc::new(|| None),
    };
    assert!((macos_handle.take_drawable)().is_none());

    let wayland_handle = WaylandSurfaceHandle {
        display_ptr: non_null,
        surface_ptr: non_null,
    };
    assert_eq!(wayland_handle.display_ptr, non_null);
}

#[test]
fn scroll_normalization_matches_platform_contracts() {
    assert_eq!(WIN32_WHEEL_DELTA, 120.0);
    assert_eq!(
        normalize_win32_wheel(
            false,
            0,
            WIN32_DEFAULT_WHEEL_LINES,
            WIN32_DEFAULT_WHEEL_CHARS
        ),
        None
    );
    assert_eq!(
        normalize_win32_wheel(false, 120, 0, WIN32_DEFAULT_WHEEL_CHARS),
        None
    );
    assert_eq!(
        normalize_win32_wheel(true, 120, WIN32_DEFAULT_WHEEL_LINES, 0),
        None
    );
    assert_eq!(
        normalize_win32_wheel(false, 120, 3, WIN32_DEFAULT_WHEEL_CHARS),
        Some(ScrollDelta::Lines { x: 0.0, y: -3.0 })
    );
    assert_eq!(
        normalize_win32_wheel(true, 120, WIN32_DEFAULT_WHEEL_LINES, 3),
        Some(ScrollDelta::Lines { x: 3.0, y: 0.0 })
    );
    assert_eq!(
        normalize_win32_wheel(
            false,
            -120,
            WIN32_WHEEL_PAGESCROLL,
            WIN32_DEFAULT_WHEEL_CHARS
        ),
        Some(ScrollDelta::Pages { x: 0.0, y: 1.0 })
    );
    assert_eq!(
        normalize_win32_wheel(true, 120, WIN32_DEFAULT_WHEEL_LINES, WIN32_WHEEL_PAGESCROLL),
        Some(ScrollDelta::Pages { x: 1.0, y: 0.0 })
    );

    assert_eq!(normalize_macos_wheel(true, 0.0, 0.0), None);
    assert_eq!(normalize_macos_wheel(true, f64::NAN, 0.0), None);
    assert_eq!(
        normalize_macos_wheel(true, -4.0, 8.0),
        Some(ScrollDelta::Pixels(PointF::new(4.0, -8.0)))
    );
    assert_eq!(
        normalize_macos_wheel(false, 0.0, -2.0),
        Some(ScrollDelta::Lines { x: 0.0, y: 2.0 })
    );

    assert_eq!(normalize_wayland_axis(false, 0.0), None);
    assert_eq!(normalize_wayland_axis(false, f64::INFINITY), None);
    assert_eq!(
        normalize_wayland_axis(false, 15.0),
        Some(ScrollDelta::Pixels(PointF::new(0.0, 15.0)))
    );
    assert_eq!(
        normalize_wayland_axis(true, -10.0),
        Some(ScrollDelta::Pixels(PointF::new(-10.0, 0.0)))
    );
}
