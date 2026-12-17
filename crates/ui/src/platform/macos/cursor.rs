use std::sync::OnceLock;

use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::{
    NSBitmapFormat, NSBitmapImageRep, NSCursor, NSDeviceRGBColorSpace, NSImage, NSImageRep,
};
use objc2_foundation::{NSPoint, NSSize};

use crate::{
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    math::ScaleFactor,
    resources::ParsedSvg,
    style::Cursor,
};

const LOGICAL_CURSOR_PT: f64 = 24.0;

const RESIZE_NWSE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M5 5h6.2l-2.1 2.1 5.8 5.8 2.1-2.1V19h-6.2l2.1-2.1-5.8-5.8L5 11.2Z"/></svg>"##;
const RESIZE_NESW_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M19 5v6.2l-2.1-2.1-5.8 5.8 2.1 2.1H5v-6.2l2.1 2.1 5.8-5.8L12.8 5Z"/></svg>"##;
const RESIZE_NS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M12 3.5L16.5 8.5H13.6V15.5H16.5L12 20.5L7.5 15.5H10.4V8.5H7.5Z"/></svg>"##;
const RESIZE_EW_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M3.5 12L8.5 7.5V10.4H15.5V7.5L20.5 12L15.5 16.5V13.6H8.5V16.5Z"/></svg>"##;
const CROSSHAIR_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M10.5 3.5h3v7h7v3h-7v7h-3v-7h-7v-3h7Z"/></svg>"##;
const MOVE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M12 2.5L15.2 6H13.2V10.8H18V8.8L21.5 12L18 15.2V13.2H13.2V18H15.2L12 21.5L8.8 18H10.8V13.2H6V15.2L2.5 12L6 8.8V10.8H10.8V6H8.8Z"/></svg>"##;
const NOT_ALLOWED_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8.5" fill="#FFFFFF" stroke="#000000" stroke-width="1.4"/><circle cx="12" cy="12" r="5.5" fill="#EF4444"/><path stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" d="M8.5 8.5L15.5 15.5"/></svg>"##;
const ROW_RESIZE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M12 4L15.5 8H13.2V10.2H18.5V11.8H5.5V10.2H10.8V8H8.5Z"/><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M12 20L15.5 16H13.2V13.8H18.5V12.2H5.5V13.8H10.8V16H8.5Z"/></svg>"##;

static SVG_NWSE: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NESW: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NS: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_EW: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_CROSSHAIR: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_MOVE: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NOT_ALLOWED: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_ROW_RESIZE: OnceLock<ParsedSvg> = OnceLock::new();

pub(crate) fn cursor_pixel_size(scale: ScaleFactor) -> u32 {
    let s = scale.value().clamp(1.0, 4.0);
    (LOGICAL_CURSOR_PT as f32 * s).round().clamp(24.0, 128.0) as u32
}

pub(crate) fn linear_premul_rgba_to_srgb_premul_rgba(src: &[u8], dst: &mut [u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        let a = s[3];
        if a == 0 {
            d.fill(0);
        } else if a == 255 {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        } else {
            let af = a as f32 / 255.0;
            let convert = |c: u8| -> u8 {
                let lin = (srgb_u8_to_linear(c) / af).clamp(0.0, 1.0);
                let srgb = linear_to_srgb_u8(lin) as f32;
                (srgb * af).round().clamp(0.0, a as f32) as u8
            };
            d[0] = convert(s[0]);
            d[1] = convert(s[1]);
            d[2] = convert(s[2]);
            d[3] = a;
        }
    }
}

fn parsed_svg_slot(slot: &'static OnceLock<ParsedSvg>, markup: &str) -> &'static ParsedSvg {
    slot.get_or_init(|| ParsedSvg::parse(markup.as_bytes()).expect("cursor svg must parse"))
}

pub(crate) enum CursorSource {
    System(fn() -> Retained<NSCursor>),
    Svg(&'static ParsedSvg),
}

pub(crate) fn cursor_source(cursor: Cursor) -> CursorSource {
    match cursor {
        Cursor::Default => CursorSource::System(NSCursor::arrowCursor),
        Cursor::Pointer => CursorSource::System(NSCursor::pointingHandCursor),
        Cursor::Text => CursorSource::System(NSCursor::IBeamCursor),
        Cursor::Grab => CursorSource::System(NSCursor::openHandCursor),
        Cursor::Grabbing => CursorSource::System(NSCursor::closedHandCursor),
        Cursor::ResizeNwse => CursorSource::Svg(parsed_svg_slot(&SVG_NWSE, RESIZE_NWSE_SVG)),
        Cursor::ResizeNesw => CursorSource::Svg(parsed_svg_slot(&SVG_NESW, RESIZE_NESW_SVG)),
        Cursor::ResizeNs => CursorSource::Svg(parsed_svg_slot(&SVG_NS, RESIZE_NS_SVG)),
        Cursor::ResizeEw => CursorSource::Svg(parsed_svg_slot(&SVG_EW, RESIZE_EW_SVG)),
        Cursor::Crosshair => CursorSource::Svg(parsed_svg_slot(&SVG_CROSSHAIR, CROSSHAIR_SVG)),
        Cursor::Move => CursorSource::Svg(parsed_svg_slot(&SVG_MOVE, MOVE_SVG)),
        Cursor::NotAllowed => CursorSource::Svg(parsed_svg_slot(&SVG_NOT_ALLOWED, NOT_ALLOWED_SVG)),
        Cursor::RowResize => CursorSource::Svg(parsed_svg_slot(&SVG_ROW_RESIZE, ROW_RESIZE_SVG)),
    }
}

pub(crate) fn build_ns_cursor_from_svg_with(
    svg: &ParsedSvg,
    size_px: u32,
    make_rep: &mut dyn FnMut(u32, u32) -> Option<Retained<NSBitmapImageRep>>,
) -> Retained<NSCursor> {
    let decoded = svg
        .rasterize(size_px, size_px)
        .expect("cursor svg rasterize");
    let Some(rep) = make_rep(decoded.width, decoded.height) else {
        return NSCursor::arrowCursor();
    };
    let dst_ptr = rep.bitmapData();
    let byte_len = decoded.pixels.len();
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, byte_len) };
    linear_premul_rgba_to_srgb_premul_rgba(&decoded.pixels, dst);
    let image = NSImage::initWithSize(
        NSImage::alloc(),
        NSSize::new(LOGICAL_CURSOR_PT, LOGICAL_CURSOR_PT),
    );
    let img_rep: &NSImageRep = &rep;
    image.addRepresentation(img_rep);
    let hot = LOGICAL_CURSOR_PT * 0.5;
    NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, NSPoint::new(hot, hot))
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

pub(crate) fn build_ns_cursor_from_svg(svg: &ParsedSvg, size_px: u32) -> Retained<NSCursor> {
    build_ns_cursor_from_svg_with(svg, size_px, &mut alloc_rgba_bitmap_rep)
}

#[derive(Default)]
pub(crate) struct MacOsCursorBank {
    cached_size_px: u32,
    custom: [Option<Retained<NSCursor>>; 13],
}

impl MacOsCursorBank {
    pub(crate) fn resolve_with(
        &mut self,
        cursor: Cursor,
        scale: ScaleFactor,
        build_custom: &mut dyn FnMut(&ParsedSvg, u32) -> Retained<NSCursor>,
    ) -> Retained<NSCursor> {
        let svg = match cursor_source(cursor) {
            CursorSource::System(make_sys) => return make_sys(),
            CursorSource::Svg(svg) => svg,
        };
        let target_px = cursor_pixel_size(scale);
        if self.cached_size_px != target_px {
            self.custom = Default::default();
            self.cached_size_px = target_px;
        }
        let idx = cursor as usize;
        if let Some(existing) = self.custom[idx].as_ref() {
            return Retained::clone(existing);
        }
        let created = build_custom(svg, target_px);
        self.custom[idx] = Some(Retained::clone(&created));
        created
    }

    pub(crate) fn resolve(&mut self, cursor: Cursor, scale: ScaleFactor) -> Retained<NSCursor> {
        self.resolve_with(cursor, scale, &mut build_ns_cursor_from_svg)
    }

    pub(crate) fn apply(&mut self, cursor: Cursor, scale: ScaleFactor) {
        self.resolve(cursor, scale).set();
    }
}
