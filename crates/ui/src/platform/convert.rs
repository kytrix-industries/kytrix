use platform_desktop_window::types::{
    CursorKind, EditorImeSnapshot as PlatformEditorImeSnapshot, PointF, RectF,
    ScrollDelta as PlatformScrollDelta, SizeF, WindowConfig as PlatformWindowConfig, WindowEvent,
};

use crate::{
    event::{EditorImeSnapshot, InputKind, ScrollDelta},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    runtime::types::WindowConfig,
    style::Cursor,
};

pub(crate) fn point_from_platform(p: PointF) -> LogicalPoint {
    LogicalPoint::new(px(p.x), px(p.y))
}

pub(crate) fn size_from_platform(s: SizeF) -> LogicalSize {
    LogicalSize::new(px(s.width), px(s.height))
}

pub(crate) fn size_to_platform(s: LogicalSize) -> SizeF {
    SizeF::new(s.width.value(), s.height.value())
}

pub(crate) fn rect_to_platform(r: LogicalRect) -> RectF {
    RectF::new(
        r.origin.x.value(),
        r.origin.y.value(),
        r.size.width.value(),
        r.size.height.value(),
    )
}

pub(crate) fn scale_from_platform(scale: f32) -> ScaleFactor {
    ScaleFactor::new(scale)
}

pub(crate) fn phys_dims_for(size: LogicalSize, scale: ScaleFactor) -> (u32, u32) {
    let dpr = scale.value().max(1.0);
    (
        (size.width.value() * dpr).round().max(1.0) as u32,
        (size.height.value() * dpr).round().max(1.0) as u32,
    )
}

pub(crate) fn cursor_to_platform(cursor: Cursor) -> CursorKind {
    match cursor {
        Cursor::Default => CursorKind::Default,
        Cursor::Pointer => CursorKind::Pointer,
        Cursor::Text => CursorKind::Text,
        Cursor::Move => CursorKind::Move,
        Cursor::Grab => CursorKind::Grab,
        Cursor::Grabbing => CursorKind::Grabbing,
        Cursor::NotAllowed => CursorKind::NotAllowed,
        Cursor::ResizeEw => CursorKind::ResizeEw,
        Cursor::ResizeNs => CursorKind::ResizeNs,
        Cursor::ResizeNwse => CursorKind::ResizeNwse,
        Cursor::ResizeNesw => CursorKind::ResizeNesw,
        Cursor::Crosshair => CursorKind::Crosshair,
        Cursor::RowResize => CursorKind::RowResize,
    }
}

pub(crate) fn scroll_delta_from_platform(delta: PlatformScrollDelta) -> ScrollDelta {
    match delta {
        PlatformScrollDelta::Pixels(p) => ScrollDelta::Pixels(point_from_platform(p)),
        PlatformScrollDelta::Lines { x, y } => ScrollDelta::Lines { x, y },
        PlatformScrollDelta::Pages { x, y } => ScrollDelta::Pages { x, y },
    }
}

pub(crate) fn ime_snapshot_to_platform(snapshot: &EditorImeSnapshot) -> PlatformEditorImeSnapshot {
    PlatformEditorImeSnapshot {
        editor_id: snapshot.editor_id,
        text: snapshot.text.clone(),
        caret_rect: rect_to_platform(snapshot.caret_rect),
    }
}

pub(crate) fn window_config_to_platform(config: &WindowConfig) -> PlatformWindowConfig {
    PlatformWindowConfig {
        title: config.title.clone(),
        size: size_to_platform(config.size),
        min_size: config.min_size.map(size_to_platform),
        max_size: config.max_size.map(size_to_platform),
        resizable: config.resizable,
        borderless_chrome: config.borderless_chrome,
        dark_mode: config.dark_mode,
    }
}

pub(crate) fn window_event_to_input(event: WindowEvent) -> InputKind {
    match event {
        WindowEvent::PointerMove {
            position,
            modifiers,
        } => InputKind::PointerMove {
            position: point_from_platform(position),
            modifiers,
        },
        WindowEvent::PointerEnter {
            position,
            modifiers,
        } => InputKind::PointerEnter {
            position: point_from_platform(position),
            modifiers,
        },
        WindowEvent::PointerLeave => InputKind::PointerLeave,
        WindowEvent::PointerDown {
            position,
            button,
            modifiers,
        } => InputKind::PointerDown {
            position: point_from_platform(position),
            button,
            modifiers,
        },
        WindowEvent::PointerUp {
            position,
            button,
            modifiers,
        } => InputKind::PointerUp {
            position: point_from_platform(position),
            button,
            modifiers,
        },
        WindowEvent::PointerCancel => InputKind::PointerCancel,
        WindowEvent::Scroll {
            position,
            delta,
            phase,
            modifiers,
        } => InputKind::Scroll {
            position: point_from_platform(position),
            delta: scroll_delta_from_platform(delta),
            phase,
            modifiers,
        },
        WindowEvent::Key {
            code,
            state,
            repeat,
            text,
            modifiers,
        } => InputKind::Key {
            code,
            state,
            repeat,
            text,
            modifiers,
        },
        WindowEvent::Ime(ev) => InputKind::Ime(ev),
        WindowEvent::WindowResized { size, scale } => InputKind::WindowResized {
            size: size_from_platform(size),
            scale: scale_from_platform(scale),
        },
        WindowEvent::WindowScaleChanged { scale } => InputKind::WindowScaleChanged {
            scale: scale_from_platform(scale),
        },
        WindowEvent::WindowFocusChanged { focused } => InputKind::WindowFocusChanged { focused },
        WindowEvent::AppearanceChanged(app) => InputKind::AppearanceChanged(app),
        WindowEvent::CloseRequested => InputKind::CloseRequested,
    }
}
