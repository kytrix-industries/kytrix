use crate::{
    event::ScrollDelta,
    math::{LogicalPoint, px},
};

pub(crate) const WIN32_WHEEL_DELTA: f32 = 120.0;
pub(crate) const WIN32_WHEEL_PAGESCROLL: u32 = u32::MAX;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) const WIN32_DEFAULT_WHEEL_LINES: u32 = 3;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) const WIN32_DEFAULT_WHEEL_CHARS: u32 = 3;

#[inline]
fn clean_axis(v: f32) -> f32 {
    if v.is_finite() && v != 0.0 { v } else { 0.0 }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[inline]
pub(crate) fn normalize_win32_wheel(
    is_horizontal: bool,
    raw_delta: i16,
    scroll_lines: u32,
    scroll_chars: u32,
) -> Option<ScrollDelta> {
    if raw_delta == 0 {
        return None;
    }
    let detents = f32::from(raw_delta) / WIN32_WHEEL_DELTA;
    if is_horizontal {
        if scroll_chars == 0 {
            return None;
        }
        if scroll_chars == WIN32_WHEEL_PAGESCROLL {
            Some(ScrollDelta::Pages {
                x: clean_axis(detents),
                y: 0.0,
            })
        } else {
            Some(ScrollDelta::Lines {
                x: clean_axis(detents * scroll_chars as f32),
                y: 0.0,
            })
        }
    } else {
        if scroll_lines == 0 {
            return None;
        }
        let down_detents = clean_axis(-detents);
        if scroll_lines == WIN32_WHEEL_PAGESCROLL {
            Some(ScrollDelta::Pages {
                x: 0.0,
                y: down_detents,
            })
        } else {
            Some(ScrollDelta::Lines {
                x: 0.0,
                y: clean_axis(down_detents * scroll_lines as f32),
            })
        }
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[inline]
pub(crate) fn normalize_macos_wheel(
    precise: bool,
    scrolling_delta_x: f64,
    scrolling_delta_y: f64,
) -> Option<ScrollDelta> {
    let dx = clean_axis(-(scrolling_delta_x as f32));
    let dy = clean_axis(-(scrolling_delta_y as f32));
    if dx == 0.0 && dy == 0.0 {
        return None;
    }
    if precise {
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))))
    } else {
        Some(ScrollDelta::Lines { x: dx, y: dy })
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[inline]
pub(crate) fn normalize_wayland_axis(is_horizontal: bool, value: f64) -> Option<ScrollDelta> {
    let v = clean_axis(value as f32);
    if v == 0.0 {
        return None;
    }
    if is_horizontal {
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(v), px(0.0))))
    } else {
        Some(ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(v))))
    }
}
