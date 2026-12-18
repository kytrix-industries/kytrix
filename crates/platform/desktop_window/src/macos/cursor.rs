use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::{
    NSBitmapFormat, NSBitmapImageRep, NSCursor, NSDeviceRGBColorSpace, NSImage, NSImageRep,
};
use objc2_foundation::{NSPoint, NSSize};

use crate::types::{CursorBitmap, CursorKind, CursorRasterizer};

const LOGICAL_CURSOR_PT: f64 = 24.0;

pub(crate) fn cursor_pixel_size(scale: f32) -> u32 {
    let s = if scale.is_finite() {
        scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    (LOGICAL_CURSOR_PT as f32 * s).round().clamp(24.0, 128.0) as u32
}

pub(crate) fn cursor_source(cursor: CursorKind) -> Option<fn() -> Retained<NSCursor>> {
    match cursor {
        CursorKind::Default => Some(NSCursor::arrowCursor),
        CursorKind::Pointer => Some(NSCursor::pointingHandCursor),
        CursorKind::Text => Some(NSCursor::IBeamCursor),
        CursorKind::Grab => Some(NSCursor::openHandCursor),
        CursorKind::Grabbing => Some(NSCursor::closedHandCursor),
        CursorKind::ResizeNwse
        | CursorKind::ResizeNesw
        | CursorKind::ResizeNs
        | CursorKind::ResizeEw
        | CursorKind::Crosshair
        | CursorKind::Move
        | CursorKind::NotAllowed
        | CursorKind::RowResize => None,
    }
}

pub(crate) fn build_ns_cursor_from_bitmap_with(
    bitmap: &CursorBitmap,
    make_rep: &mut dyn FnMut(u32, u32) -> Option<Retained<NSBitmapImageRep>>,
) -> Retained<NSCursor> {
    let expected_len = bitmap.width as usize * bitmap.height as usize * 4;
    if bitmap.width == 0 || bitmap.height == 0 || bitmap.rgba_premul.len() != expected_len {
        return NSCursor::arrowCursor();
    }
    let Some(rep) = make_rep(bitmap.width, bitmap.height) else {
        return NSCursor::arrowCursor();
    };
    let dst_ptr = rep.bitmapData();
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, expected_len) };
    dst.copy_from_slice(&bitmap.rgba_premul);
    let image = NSImage::initWithSize(
        NSImage::alloc(),
        NSSize::new(LOGICAL_CURSOR_PT, LOGICAL_CURSOR_PT),
    );
    let img_rep: &NSImageRep = &rep;
    image.addRepresentation(img_rep);
    let hot_x = (f64::from(bitmap.hotspot_x) * LOGICAL_CURSOR_PT / f64::from(bitmap.width))
        .clamp(0.0, LOGICAL_CURSOR_PT);
    let hot_y = (f64::from(bitmap.hotspot_y) * LOGICAL_CURSOR_PT / f64::from(bitmap.height))
        .clamp(0.0, LOGICAL_CURSOR_PT);
    NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, NSPoint::new(hot_x, hot_y))
}

fn alloc_rgba_bitmap_rep(width: u32, height: u32) -> Option<Retained<NSBitmapImageRep>> {
    unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            NSBitmapFormat::empty(),
            (width * 4) as isize,
            32,
        )
    }
}

pub(crate) fn build_ns_cursor_from_bitmap(bitmap: &CursorBitmap) -> Retained<NSCursor> {
    build_ns_cursor_from_bitmap_with(bitmap, &mut alloc_rgba_bitmap_rep)
}

#[derive(Default)]
pub(crate) struct MacOsCursorBank {
    rasterizer: Option<CursorRasterizer>,
    cached_size_px: u32,
    custom: [Option<Retained<NSCursor>>; 13],
}

impl MacOsCursorBank {
    pub(crate) fn new(rasterizer: Option<CursorRasterizer>) -> Self {
        Self {
            rasterizer,
            ..Self::default()
        }
    }

    pub(crate) fn resolve_with(
        &mut self,
        cursor: CursorKind,
        scale: f32,
        build_custom: &mut dyn FnMut(&CursorBitmap) -> Retained<NSCursor>,
    ) -> Retained<NSCursor> {
        if let Some(make_sys) = cursor_source(cursor) {
            return make_sys();
        }
        let target_px = cursor_pixel_size(scale);
        if self.cached_size_px != target_px {
            self.custom = Default::default();
            self.cached_size_px = target_px;
        }
        let idx = cursor as usize;
        if let Some(existing) = self.custom[idx].as_ref() {
            return Retained::clone(existing);
        }
        let Some(rast) = self.rasterizer.as_ref() else {
            return NSCursor::arrowCursor();
        };
        let Some(bitmap) = rast(cursor, target_px) else {
            return NSCursor::arrowCursor();
        };
        let created = build_custom(&bitmap);
        self.custom[idx] = Some(Retained::clone(&created));
        created
    }

    pub(crate) fn resolve(&mut self, cursor: CursorKind, scale: f32) -> Retained<NSCursor> {
        self.resolve_with(cursor, scale, &mut build_ns_cursor_from_bitmap)
    }

    pub(crate) fn apply(&mut self, cursor: CursorKind, scale: f32) {
        self.resolve(cursor, scale).set();
    }
}
