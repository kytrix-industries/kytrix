use std::sync::{Arc, OnceLock};

use platform_desktop_window::types::{CursorBitmap, CursorKind, CursorRasterizer};

use crate::{
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    resources::ParsedSvg,
};

const GRAB_SVG_SOURCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" d="M12.5 23.4c-.8 0-1.1-.8-1.3-1.8-.3-1-1.9-2.5-3.8-4.3-.9-.8-1-2.2 0-2.7.8-.3 2.3-.2 3.2.2l.8.5-.7-6.2a1.45 1.45 0 0 1 2.85-.3l.95 2.4V8a1.5 1.5 0 0 1 3 0v1a1.5 1.5 0 0 1 3 0v3a1.45 1.45 0 0 1 2.9 0v3c0 2.8-1.3 5.4-3.4 7.5-.6.6-1 .9-1.5.9z"/><path fill="none" stroke="#000000" stroke-width="1" stroke-linecap="round" d="M14.5 11.2v2.5M17.5 8.8v4.9M20.5 11.8v2.5M11.4 15.3l.8 1.4"/></svg>"##;
const GRABBING_SVG_SOURCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" d="M12.5 23.4c-.8 0-1.1-.8-1.3-1.8-.3-1.1-1.6-2.2-1.6-3.9v-1.5c0-1.2.8-2 1.9-2.1V13a1.5 1.5 0 0 1 3 0v-1a1.5 1.5 0 0 1 3 0v1a1.5 1.5 0 0 1 3 0v.4a1.1 1.15 0 0 1 2 .8v2.3c0 2.3-1 4.4-2.5 6-.6.6-1 .9-1.5.9z"/><path fill="none" stroke="#000000" stroke-width="1" stroke-linecap="round" d="M14.5 12.6v1.9M17.5 12.4v2.1M20.5 13.4v1.7M11.5 14.3c0 .9.2 1.6.8 2.2"/></svg>"##;
const RESIZE_NWSE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M5 5h6.2l-2.1 2.1 5.8 5.8 2.1-2.1V19h-6.2l2.1-2.1-5.8-5.8L5 11.2Z"/></svg>"##;
const RESIZE_NESW_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M19 5v6.2l-2.1-2.1-5.8 5.8 2.1 2.1H5v-6.2l2.1 2.1 5.8-5.8L12.8 5Z"/></svg>"##;
const RESIZE_NS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M12 3.5L16.5 8.5H13.6V15.5H16.5L12 20.5L7.5 15.5H10.4V8.5H7.5Z"/></svg>"##;
const RESIZE_EW_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.2" stroke-linejoin="round" d="M3.5 12L8.5 7.5V10.4H15.5V7.5L20.5 12L15.5 16.5V13.6H8.5V16.5Z"/></svg>"##;
const CROSSHAIR_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M10.5 3.5h3v7h7v3h-7v7h-3v-7h-7v-3h7Z"/></svg>"##;
const MOVE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M12 2.5L15.2 6H13.2V10.8H18V8.8L21.5 12L18 15.2V13.2H13.2V18H15.2L12 21.5L8.8 18H10.8V13.2H6V15.2L2.5 12L6 8.8V10.8H10.8V6H8.8Z"/></svg>"##;
const NOT_ALLOWED_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8.5" fill="#FFFFFF" stroke="#000000" stroke-width="1.4"/><circle cx="12" cy="12" r="5.5" fill="#EF4444"/><path stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" d="M8.5 8.5L15.5 15.5"/></svg>"##;
const WIN_ROW_RESIZE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.1" stroke-linejoin="miter" d="M16 5.5L20.5 10.5H17.5V13H24.5V15H7.5V13H14.5V10.5H11.5Z"/><path fill="#FFFFFF" stroke="#000000" stroke-width="1.1" stroke-linejoin="miter" d="M16 26.5L20.5 21.5H17.5V19H24.5V17H7.5V19H14.5V21.5H11.5Z"/></svg>"##;
const MAC_ROW_RESIZE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M12 4L15.5 8H13.2V10.2H18.5V11.8H5.5V10.2H10.8V8H8.5Z"/><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linejoin="round" d="M12 20L15.5 16H13.2V13.8H18.5V12.2H5.5V13.8H10.8V16H8.5Z"/></svg>"##;

static SVG_GRAB: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_GRABBING: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NWSE: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NESW: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NS: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_EW: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_CROSSHAIR: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_MOVE: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_NOT_ALLOWED: OnceLock<ParsedSvg> = OnceLock::new();
static SVG_ROW_RESIZE: OnceLock<ParsedSvg> = OnceLock::new();

fn parsed_svg_slot(slot: &'static OnceLock<ParsedSvg>, markup: &str) -> &'static ParsedSvg {
    slot.get_or_init(|| ParsedSvg::parse(markup.as_bytes()).expect("cursor svg must parse"))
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
            d.copy_from_slice(s);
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

pub(crate) fn cursor_svg(kind: CursorKind) -> Option<&'static ParsedSvg> {
    match kind {
        CursorKind::Default | CursorKind::Pointer | CursorKind::Text => None,
        CursorKind::Grab => Some(parsed_svg_slot(&SVG_GRAB, GRAB_SVG_SOURCE)),
        CursorKind::Grabbing => Some(parsed_svg_slot(&SVG_GRABBING, GRABBING_SVG_SOURCE)),
        CursorKind::ResizeNwse => Some(parsed_svg_slot(&SVG_NWSE, RESIZE_NWSE_SVG)),
        CursorKind::ResizeNesw => Some(parsed_svg_slot(&SVG_NESW, RESIZE_NESW_SVG)),
        CursorKind::ResizeNs => Some(parsed_svg_slot(&SVG_NS, RESIZE_NS_SVG)),
        CursorKind::ResizeEw => Some(parsed_svg_slot(&SVG_EW, RESIZE_EW_SVG)),
        CursorKind::Crosshair => Some(parsed_svg_slot(&SVG_CROSSHAIR, CROSSHAIR_SVG)),
        CursorKind::Move => Some(parsed_svg_slot(&SVG_MOVE, MOVE_SVG)),
        CursorKind::NotAllowed => Some(parsed_svg_slot(&SVG_NOT_ALLOWED, NOT_ALLOWED_SVG)),
        CursorKind::RowResize => Some(parsed_svg_slot(
            &SVG_ROW_RESIZE,
            if cfg!(target_os = "macos") {
                MAC_ROW_RESIZE_SVG
            } else {
                WIN_ROW_RESIZE_SVG
            },
        )),
    }
}

pub(crate) fn rasterize_cursor(kind: CursorKind, size_px: u32) -> Option<CursorBitmap> {
    let svg = cursor_svg(kind)?;
    let dim = size_px.clamp(16, 256);
    let decoded = svg.rasterize(dim, dim).ok()?;
    let mut rgba_premul = vec![0u8; decoded.pixels.len()];
    linear_premul_rgba_to_srgb_premul_rgba(&decoded.pixels, &mut rgba_premul);
    let hotspot_x = decoded.width as f32 * 0.5;
    let hotspot_y = decoded.height as f32 * 0.5;
    Some(CursorBitmap {
        width: decoded.width,
        height: decoded.height,
        hotspot_x,
        hotspot_y,
        rgba_premul,
    })
}

pub(crate) fn cursor_rasterizer() -> CursorRasterizer {
    Arc::new(rasterize_cursor)
}
