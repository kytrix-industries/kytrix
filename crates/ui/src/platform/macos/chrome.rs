use objc2::rc::Retained;
use objc2_app_kit::{
    NSButton, NSColor, NSView, NSWindow, NSWindowButton, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSUserDefaults, ns_string};
use smallvec::SmallVec;

use crate::{
    math::{LogicalPoint, LogicalSize},
    platform::types::ChromeLayout,
};

pub const MACOS_TRAFFIC_LIGHT_INSET_LEFT: f32 = 72.0;
pub const MACOS_TITLEBAR_HEIGHT: f32 = 40.0;
const MACOS_TRAFFIC_LIGHT_MIN_ALIGN_PAD_X: f64 = 9.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TitlebarDoubleClickAction {
    Minimize,
    Zoom,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TitlebarAncestorMetrics {
    pub frame: NSRect,
    pub alignment_rect: NSRect,
    pub flipped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrafficLightButtonMetrics {
    pub frame: NSRect,
    pub alignment_rect: NSRect,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TrafficLightLayoutPlan {
    pub ancestor_frames: SmallVec<[(usize, NSRect); 3]>,
    pub group_move: Option<(usize, NSPoint)>,
    pub button_origins: SmallVec<[(usize, NSPoint); 3]>,
}

impl TrafficLightLayoutPlan {
    pub(crate) fn is_empty(&self) -> bool {
        self.ancestor_frames.is_empty()
            && self.group_move.is_none()
            && self.button_origins.is_empty()
    }
}

fn rects_close(a: NSRect, b: NSRect) -> bool {
    (a.origin.x - b.origin.x).abs() <= 0.001
        && (a.origin.y - b.origin.y).abs() <= 0.001
        && (a.size.width - b.size.width).abs() <= 0.001
        && (a.size.height - b.size.height).abs() <= 0.001
}

pub(crate) fn compute_centered_origin_y(
    frame: NSRect,
    alignment_rect: NSRect,
    target_mid_y: f64,
    parent_height: f64,
    scale: f64,
) -> f64 {
    let align_mid_offset = if alignment_rect.size.height > 0.0 {
        (alignment_rect.origin.y - frame.origin.y) + alignment_rect.size.height * 0.5
    } else {
        frame.size.height * 0.5
    };
    let s = scale.max(1.0);
    let raw = target_mid_y - align_mid_offset;
    let snapped = (raw * s).round() / s;
    if parent_height >= frame.size.height {
        snapped.clamp(0.0, parent_height - frame.size.height)
    } else {
        snapped
    }
}

pub(crate) fn compute_traffic_light_inset_for_span(group_width: f64, native_min_x: f64) -> f64 {
    let side_pad = native_min_x.max(MACOS_TRAFFIC_LIGHT_MIN_ALIGN_PAD_X);
    (group_width + 2.0 * side_pad)
        .ceil()
        .max(f64::from(MACOS_TRAFFIC_LIGHT_INSET_LEFT))
}

fn button_align_span_x(buttons: &[TrafficLightButtonMetrics]) -> Option<(f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for btn in buttons {
        let rect = if btn.alignment_rect.size.width > 0.0 {
            btn.alignment_rect
        } else {
            btn.frame
        };
        if rect.size.width > 0.0 {
            min_x = min_x.min(rect.origin.x);
            max_x = max_x.max(rect.origin.x + rect.size.width);
        }
    }
    (min_x.is_finite() && max_x > min_x).then_some((min_x, max_x))
}

pub(crate) fn compute_centered_delta_x(
    cur_align_min_x: f64,
    group_width: f64,
    min_movable_x: f64,
    max_movable_right: f64,
    parent_width: f64,
    native_min_x: f64,
    scale: f64,
) -> f64 {
    if group_width <= 0.0 {
        return 0.0;
    }
    let eff_native_min_x = if native_min_x > 0.0 {
        native_min_x
    } else {
        cur_align_min_x
    };
    let inset_left = compute_traffic_light_inset_for_span(group_width, eff_native_min_x);
    let s = scale.max(1.0);
    let target_min_x = ((inset_left - group_width) * 0.5 * s).round() / s;
    let raw_delta = target_min_x - cur_align_min_x;
    let movable_w = max_movable_right - min_movable_x;
    if parent_width >= movable_w {
        raw_delta.clamp(-min_movable_x, parent_width - max_movable_right)
    } else {
        raw_delta
    }
}

pub(crate) fn plan_traffic_light_layout(
    titlebar_height: f64,
    native_min_x: f64,
    scale: f64,
    theme_bounds: NSRect,
    theme_flipped: bool,
    ancestors: &[TitlebarAncestorMetrics],
    buttons: &[TrafficLightButtonMetrics],
) -> TrafficLightLayoutPlan {
    let mut plan = TrafficLightLayoutPlan::default();
    if titlebar_height <= 0.0 || ancestors.is_empty() || buttons.is_empty() {
        return plan;
    }

    let s = scale.max(1.0);
    let max_btn_h = buttons
        .iter()
        .map(|b| b.frame.size.height)
        .fold(0.0_f64, f64::max);
    let eff_h = titlebar_height
        .max(max_btn_h)
        .min(theme_bounds.size.height.max(1.0));
    let center_from_top = (titlebar_height * 0.5).min(eff_h * 0.5);
    let total_btn_offset_x: f64 = ancestors.iter().map(|a| a.frame.origin.x).sum();
    let align_span_x = button_align_span_x(buttons);

    let top = ancestors[0];
    let top_y = if theme_flipped {
        0.0
    } else {
        (theme_bounds.size.height - eff_h).max(0.0)
    };
    let desired_top = NSRect::new(
        NSPoint::new(top.frame.origin.x, top_y),
        NSSize::new(top.frame.size.width, eff_h),
    );
    if !rects_close(top.frame, desired_top) {
        plan.ancestor_frames.push((0, desired_top));
    }

    let mut parent_w = top.frame.size.width;
    let mut parent_h = eff_h;
    let mut target_mid_y = if top.flipped {
        center_from_top
    } else {
        parent_h - center_from_top
    };

    for (idx, anc) in ancestors.iter().enumerate().skip(1) {
        if anc.frame.size.width < theme_bounds.size.width * 0.5 {
            let delta_x = align_span_x.map_or(0.0, |(min_x, max_x)| {
                compute_centered_delta_x(
                    total_btn_offset_x + min_x,
                    max_x - min_x,
                    anc.frame.origin.x,
                    anc.frame.origin.x + anc.frame.size.width,
                    parent_w,
                    native_min_x,
                    s,
                )
            });
            let new_x = ((anc.frame.origin.x + delta_x) * s).round() / s;
            let new_y = compute_centered_origin_y(
                anc.frame,
                anc.alignment_rect,
                target_mid_y,
                parent_h,
                scale,
            );
            if (anc.frame.origin.x - new_x).abs() > 0.001
                || (anc.frame.origin.y - new_y).abs() > 0.001
            {
                plan.group_move = Some((idx, NSPoint::new(new_x, new_y)));
            }
            return plan;
        }
        let desired = NSRect::new(
            NSPoint::new(anc.frame.origin.x, 0.0),
            NSSize::new(anc.frame.size.width, parent_h),
        );
        if !rects_close(anc.frame, desired) {
            plan.ancestor_frames.push((idx, desired));
        }
        parent_w = desired.size.width;
        parent_h = desired.size.height;
        target_mid_y = if anc.flipped {
            center_from_top
        } else {
            parent_h - center_from_top
        };
    }

    let delta_x = align_span_x.map_or(0.0, |(min_x, max_x)| {
        let min_frame_x = buttons
            .iter()
            .map(|b| b.frame.origin.x)
            .fold(f64::INFINITY, f64::min);
        let max_frame_right = buttons
            .iter()
            .map(|b| b.frame.origin.x + b.frame.size.width)
            .fold(f64::NEG_INFINITY, f64::max);
        compute_centered_delta_x(
            total_btn_offset_x + min_x,
            max_x - min_x,
            min_frame_x,
            max_frame_right,
            parent_w,
            native_min_x,
            s,
        )
    });

    for (idx, btn) in buttons.iter().enumerate() {
        let new_x = ((btn.frame.origin.x + delta_x) * s).round() / s;
        let new_y =
            compute_centered_origin_y(btn.frame, btn.alignment_rect, target_mid_y, parent_h, scale);
        if (btn.frame.origin.x - new_x).abs() > 0.001 || (btn.frame.origin.y - new_y).abs() > 0.001
        {
            plan.button_origins.push((idx, NSPoint::new(new_x, new_y)));
        }
    }

    plan
}

pub(crate) fn compute_traffic_light_inset_left(
    buttons_in_window: &[NSRect],
    native_min_x: f64,
) -> f32 {
    let mut min_left = f64::INFINITY;
    let mut max_right = f64::NEG_INFINITY;
    for rect in buttons_in_window {
        if rect.size.width > 0.0 {
            min_left = min_left.min(rect.origin.x);
            max_right = max_right.max(rect.origin.x + rect.size.width);
        }
    }
    if !min_left.is_finite() || max_right <= min_left {
        return MACOS_TRAFFIC_LIGHT_INSET_LEFT;
    }
    let eff_native_min_x = if native_min_x > 0.0 {
        native_min_x
    } else {
        min_left
    };
    compute_traffic_light_inset_for_span(max_right - min_left, eff_native_min_x) as f32
}

pub(crate) fn collect_titlebar_ancestors(
    button_parent: Retained<NSView>,
    theme_frame: &NSView,
) -> Option<SmallVec<[Retained<NSView>; 4]>> {
    let theme_ptr = std::ptr::from_ref(theme_frame);
    let mut chain: SmallVec<[Retained<NSView>; 4]> = SmallVec::new();
    let mut current = button_parent;
    loop {
        if std::ptr::from_ref(&*current) == theme_ptr {
            return None;
        }
        chain.push(Retained::clone(&current));
        let next = unsafe { current.superview() }?;
        if std::ptr::from_ref(&*next) == theme_ptr {
            chain.reverse();
            return Some(chain);
        }
        current = next;
    }
}

pub(crate) fn apply_traffic_light_plan(
    ancestors: &[&NSView],
    buttons: &[&NSView],
    plan: &TrafficLightLayoutPlan,
) {
    for &(idx, rect) in &plan.ancestor_frames {
        ancestors[idx].setFrame(rect);
    }
    if let Some((idx, origin)) = plan.group_move {
        ancestors[idx].setFrameOrigin(origin);
    }
    for &(idx, origin) in &plan.button_origins {
        buttons[idx].setFrameOrigin(origin);
    }
}

pub(crate) fn position_window_traffic_lights_with(
    window: &NSWindow,
    titlebar_height: f64,
    native_min_x: f64,
    is_fullscreen: bool,
    button_getter: &mut dyn FnMut(NSWindowButton) -> Option<Retained<NSButton>>,
    theme_frame_getter: &mut dyn FnMut() -> Option<Retained<NSView>>,
) -> bool {
    if titlebar_height <= 0.0 || is_fullscreen {
        return false;
    }
    let mut buttons: SmallVec<[Retained<NSButton>; 3]> = SmallVec::new();
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(btn) = button_getter(kind) {
            buttons.push(btn);
        }
    }
    let Some(first_btn) = buttons.first() else {
        return false;
    };
    let Some(button_parent) = (unsafe { first_btn.superview() }) else {
        return false;
    };
    let win_ptr = std::ptr::from_ref(window);
    if !button_parent
        .window()
        .is_some_and(|w| std::ptr::from_ref(&*w) == win_ptr)
    {
        return false;
    }
    let Some(theme_frame) = theme_frame_getter() else {
        return false;
    };
    let Some(ancestors) = collect_titlebar_ancestors(Retained::clone(&button_parent), &theme_frame)
    else {
        return false;
    };

    let ancestor_metrics: SmallVec<[TitlebarAncestorMetrics; 4]> = ancestors
        .iter()
        .map(|view| {
            let frame = view.frame();
            TitlebarAncestorMetrics {
                frame,
                alignment_rect: view.alignmentRectForFrame(frame),
                flipped: view.isFlipped(),
            }
        })
        .collect();
    let button_metrics: SmallVec<[TrafficLightButtonMetrics; 3]> = buttons
        .iter()
        .map(|btn| {
            let frame = btn.frame();
            TrafficLightButtonMetrics {
                frame,
                alignment_rect: btn.alignmentRectForFrame(frame),
            }
        })
        .collect();
    let scale = window.backingScaleFactor();
    let plan = plan_traffic_light_layout(
        titlebar_height,
        native_min_x,
        scale,
        theme_frame.bounds(),
        theme_frame.isFlipped(),
        &ancestor_metrics,
        &button_metrics,
    );
    if plan.is_empty() {
        return false;
    }

    let ancestor_refs: SmallVec<[&NSView; 4]> = ancestors.iter().map(|v| &**v).collect();
    let button_refs: SmallVec<[&NSView; 3]> = buttons.iter().map(|b| -> &NSView { b }).collect();
    apply_traffic_light_plan(&ancestor_refs, &button_refs, &plan);
    button_parent.updateTrackingAreas();
    theme_frame.viewDidEndLiveResize();
    true
}

pub(crate) fn position_window_traffic_lights(
    window: &NSWindow,
    titlebar_height: f64,
    native_min_x: f64,
) -> bool {
    let is_fullscreen = window.styleMask().contains(NSWindowStyleMask::FullScreen);
    position_window_traffic_lights_with(
        window,
        titlebar_height,
        native_min_x,
        is_fullscreen,
        &mut |kind| window.standardWindowButton(kind),
        &mut || {
            window
                .contentView()
                .and_then(|cv| unsafe { cv.superview() })
        },
    )
}

pub(crate) fn measure_window_traffic_light_min_x_with(
    button_rect: &mut dyn FnMut(NSWindowButton) -> Option<NSRect>,
) -> f64 {
    let mut min_left = f64::INFINITY;
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(rect) = button_rect(kind)
            && rect.size.width > 0.0
        {
            min_left = min_left.min(rect.origin.x);
        }
    }
    if min_left.is_finite() { min_left } else { 0.0 }
}

pub(crate) fn measure_window_traffic_light_min_x(window: &NSWindow) -> f64 {
    measure_window_traffic_light_min_x_with(&mut |kind| {
        window.standardWindowButton(kind).map(|btn| {
            let aligned_bounds = btn.alignmentRectForFrame(btn.bounds());
            btn.convertRect_toView(aligned_bounds, None)
        })
    })
}

pub(crate) fn measure_window_traffic_light_inset_left_with(
    native_min_x: f64,
    button_rect: &mut dyn FnMut(NSWindowButton) -> Option<NSRect>,
) -> f32 {
    let mut rects: SmallVec<[NSRect; 3]> = SmallVec::new();
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(rect) = button_rect(kind) {
            rects.push(rect);
        }
    }
    compute_traffic_light_inset_left(&rects, native_min_x)
}

pub(crate) fn measure_window_traffic_light_inset_left(window: &NSWindow, native_min_x: f64) -> f32 {
    measure_window_traffic_light_inset_left_with(native_min_x, &mut |kind| {
        window.standardWindowButton(kind).map(|btn| {
            let aligned_bounds = btn.alignmentRectForFrame(btn.bounds());
            btn.convertRect_toView(aligned_bounds, None)
        })
    })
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
        .map(|s: Retained<NSString>| s.to_string());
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
