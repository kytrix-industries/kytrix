use crate::{
    math::{LogicalPoint, LogicalSize},
    platform::types::ChromeLayout,
};

pub const MACOS_TRAFFIC_LIGHT_INSET_LEFT: f32 = 78.0;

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
