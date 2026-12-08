use super::{Window, surface::covering_surface};
use crate::math::DevicePixelRatio;

pub(crate) fn scale(window: &Window) -> DevicePixelRatio {
    window.scale
}

pub(crate) fn set_scale(window: &mut Window, scale: DevicePixelRatio) {
    window.scale = scale;
    window.dpi_epoch = window.dpi_epoch.wrapping_add(1);
    window.full_damage_pending = true;
    window.tree.set_layout_scale(scale);
    window.tree.mark_all_text_dirty();
    window.a11y.note_bounds_changed();
    if !window.surface_from_platform {
        window.surface = covering_surface(window.size(), window.scale);
    }
    window.resources.note_surface(window.surface);
}

pub(crate) fn dpi_epoch(window: &Window) -> u32 {
    window.dpi_epoch
}
