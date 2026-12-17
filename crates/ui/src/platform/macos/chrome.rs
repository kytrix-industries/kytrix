use objc2_app_kit::{NSColor, NSWindow, NSWindowCollectionBehavior, NSWindowTitleVisibility};
use objc2_foundation::{NSString, NSUserDefaults, ns_string};

use crate::{
    math::{LogicalPoint, LogicalSize},
    platform::types::ChromeLayout,
};

pub const MACOS_TRAFFIC_LIGHT_INSET_LEFT: f32 = 78.0;
pub const MACOS_TITLEBAR_HEIGHT: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TitlebarDoubleClickAction {
    Minimize,
    Zoom,
    None,
}

pub(crate) fn resolve_titlebar_double_click_action(
    default_action: Option<&str>,
    resizable: bool,
) -> TitlebarDoubleClickAction {
    if matches!(default_action, Some(s) if s.eq_ignore_ascii_case("Minimize")) {
        TitlebarDoubleClickAction::Minimize
    } else if resizable {
        TitlebarDoubleClickAction::Zoom
    } else {
        TitlebarDoubleClickAction::None
    }
}

pub(crate) fn system_titlebar_double_click_action(resizable: bool) -> TitlebarDoubleClickAction {
    let defaults = NSUserDefaults::standardUserDefaults();
    let val = defaults
        .stringForKey(ns_string!("AppleActionOnDoubleClick"))
        .map(|s: objc2::rc::Retained<NSString>| s.to_string());
    resolve_titlebar_double_click_action(val.as_deref(), resizable)
}

pub(crate) fn perform_titlebar_double_click(window: &NSWindow, resizable: bool) {
    match system_titlebar_double_click_action(resizable) {
        TitlebarDoubleClickAction::Minimize => window.miniaturize(None),
        TitlebarDoubleClickAction::Zoom => window.zoom(None),
        TitlebarDoubleClickAction::None => {}
    }
}

pub(crate) fn canvas_background_rgb(dark_mode: bool) -> (f64, f64, f64) {
    if dark_mode {
        (
            f64::from(0x16) / 255.0,
            f64::from(0x16) / 255.0,
            f64::from(0x1A) / 255.0,
        )
    } else {
        (
            f64::from(0xF4) / 255.0,
            f64::from(0xF4) / 255.0,
            f64::from(0xF6) / 255.0,
        )
    }
}

pub(crate) fn update_window_background(window: &NSWindow, dark_mode: bool) {
    let (r, g, b) = canvas_background_rgb(dark_mode);
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
    window.setBackgroundColor(Some(&color));
}

pub(crate) fn configure_window_chrome(
    window: &NSWindow,
    borderless_chrome: bool,
    resizable: bool,
    dark_mode: bool,
) {
    if borderless_chrome {
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    }
    if resizable {
        let mut behavior = window.collectionBehavior();
        behavior |= NSWindowCollectionBehavior::FullScreenPrimary;
        window.setCollectionBehavior(behavior);
    }
    update_window_background(window, dark_mode);
}

pub(crate) fn is_in_drag_region(pt: LogicalPoint, dpr: f32, chrome: &ChromeLayout) -> bool {
    let s = dpr.max(1.0);
    let (px_x, px_y) = ((pt.x.0 * s).round() as i32, (pt.y.0 * s).round() as i32);
    if !chrome.drag_rects.is_empty() {
        chrome.drag_rects.iter().any(|&r| {
            r[2] > 0
                && r[3] > 0
                && px_x >= r[0]
                && px_x < r[0].saturating_add(r[2])
                && px_y >= r[1]
                && px_y < r[1].saturating_add(r[3])
        })
    } else {
        let inset = (MACOS_TRAFFIC_LIGHT_INSET_LEFT * s).round() as i32;
        chrome.titlebar_height > 0 && px_x >= inset && (0..chrome.titlebar_height).contains(&px_y)
    }
}

pub(crate) fn flip_cocoa_y(cocoa_y: f64, content_h: f64) -> f32 {
    (content_h - cocoa_y).max(0.0) as f32
}

pub(crate) fn flip_rect_to_cocoa(
    origin_x: f32,
    origin_y: f32,
    width: f32,
    height: f32,
    window_size: LogicalSize,
) -> (f64, f64, f64, f64) {
    let h = f64::from(height.max(1.0));
    let y = f64::from(window_size.height.0) - f64::from(origin_y) - h;
    (f64::from(origin_x), y, f64::from(width.max(1.0)), h)
}
