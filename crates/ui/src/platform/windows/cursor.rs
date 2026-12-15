use std::sync::OnceLock;

#[cfg(test)]
use windows::Win32::UI::WindowsAndMessaging::SetCursor;
use windows::{
    Win32::{
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
            DeleteObject, HBITMAP,
        },
        UI::{
            HiDpi::GetSystemMetricsForDpi,
            WindowsAndMessaging::{
                CreateIconIndirect, DestroyIcon, HCURSOR, HICON, ICONINFO, IDC_ARROW, IDC_CROSS,
                IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE,
                IDC_SIZEWE, LoadCursorW, SM_CXCURSOR,
            },
        },
    },
    core::{BOOL, PCWSTR},
};

#[cfg(test)]
use crate::resources::DecodedImage;
use crate::{
    color::{linear_to_srgb_u8, srgb_u8_to_linear},
    math::ScaleFactor,
    resources::ParsedSvg,
    style::Cursor,
};

const STANDARD_IDS: [PCWSTR; 13] = [
    IDC_ARROW,
    IDC_HAND,
    IDC_IBEAM,
    IDC_SIZEALL,
    IDC_SIZEALL,
    IDC_SIZEALL,
    IDC_NO,
    IDC_SIZEWE,
    IDC_SIZENS,
    IDC_SIZENWSE,
    IDC_SIZENESW,
    IDC_CROSS,
    IDC_SIZENS,
];

const GRAB_SVG_SOURCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" d="M12.5 23.4c-.8 0-1.1-.8-1.3-1.8-.3-1-1.9-2.5-3.8-4.3-.9-.8-1-2.2 0-2.7.8-.3 2.3-.2 3.2.2l.8.5-.7-6.2a1.45 1.45 0 0 1 2.85-.3l.95 2.4V8a1.5 1.5 0 0 1 3 0v1a1.5 1.5 0 0 1 3 0v3a1.45 1.45 0 0 1 2.9 0v3c0 2.8-1.3 5.4-3.4 7.5-.6.6-1 .9-1.5.9z"/><path fill="none" stroke="#000000" stroke-width="1" stroke-linecap="round" d="M14.5 11.2v2.5M17.5 8.8v4.9M20.5 11.8v2.5M11.4 15.3l.8 1.4"/></svg>"##;

const GRABBING_SVG_SOURCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round" d="M12.5 23.4c-.8 0-1.1-.8-1.3-1.8-.3-1.1-1.6-2.2-1.6-3.9v-1.5c0-1.2.8-2 1.9-2.1V13a1.5 1.5 0 0 1 3 0v-1a1.5 1.5 0 0 1 3 0v1a1.5 1.5 0 0 1 3 0v.4a1.1 1.15 0 0 1 2 .8v2.3c0 2.3-1 4.4-2.5 6-.6.6-1 .9-1.5.9z"/><path fill="none" stroke="#000000" stroke-width="1" stroke-linecap="round" d="M14.5 12.6v1.9M17.5 12.4v2.1M20.5 13.4v1.7M11.5 14.3c0 .9.2 1.6.8 2.2"/></svg>"##;

const ROW_RESIZE_SVG_SOURCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#FFFFFF" stroke="#000000" stroke-width="1.1" stroke-linejoin="miter" d="M16 5.5L20.5 10.5H17.5V13H24.5V15H7.5V13H14.5V10.5H11.5Z"/><path fill="#FFFFFF" stroke="#000000" stroke-width="1.1" stroke-linejoin="miter" d="M16 26.5L20.5 21.5H17.5V19H24.5V17H7.5V19H14.5V21.5H11.5Z"/></svg>"##;

static GRAB_SVG: OnceLock<ParsedSvg> = OnceLock::new();
static GRABBING_SVG: OnceLock<ParsedSvg> = OnceLock::new();
static ROW_RESIZE_SVG: OnceLock<ParsedSvg> = OnceLock::new();

pub(crate) fn cursor_pixel_size(scale: ScaleFactor) -> u32 {
    let dpi = (scale.value().max(1.0) * 96.0).round() as u32;
    let metric = unsafe { GetSystemMetricsForDpi(SM_CXCURSOR, dpi) };
    metric.clamp(24, 256) as u32
}

fn parsed_grab_svg() -> &'static ParsedSvg {
    GRAB_SVG.get_or_init(|| {
        ParsedSvg::parse(GRAB_SVG_SOURCE.as_bytes()).expect("embedded grab cursor svg must parse")
    })
}

fn parsed_grabbing_svg() -> &'static ParsedSvg {
    GRABBING_SVG.get_or_init(|| {
        ParsedSvg::parse(GRABBING_SVG_SOURCE.as_bytes())
            .expect("embedded grabbing cursor svg must parse")
    })
}

fn parsed_row_resize_svg() -> &'static ParsedSvg {
    ROW_RESIZE_SVG.get_or_init(|| {
        ParsedSvg::parse(ROW_RESIZE_SVG_SOURCE.as_bytes())
            .expect("embedded row-resize cursor svg must parse")
    })
}

#[cfg(test)]
pub(crate) fn rasterize_custom_cursors(size_px: u32) -> (DecodedImage, DecodedImage) {
    (
        parsed_grab_svg()
            .rasterize(size_px, size_px)
            .expect("grab cursor raster"),
        parsed_grabbing_svg()
            .rasterize(size_px, size_px)
            .expect("grabbing cursor raster"),
    )
}

#[cfg(test)]
pub(crate) fn rasterize_row_resize_cursor(size_px: u32) -> DecodedImage {
    parsed_row_resize_svg()
        .rasterize(size_px, size_px)
        .expect("row-resize cursor raster")
}

pub(crate) fn linear_premul_rgba_to_srgb_premul_bgra(src: &[u8], dst: &mut [u8]) {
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
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        } else {
            let af = a as f32 / 255.0;
            let convert = |c: u8| -> u8 {
                let lin = (srgb_u8_to_linear(c) / af).clamp(0.0, 1.0);
                let srgb = linear_to_srgb_u8(lin) as f32;
                (srgb * af).round().clamp(0.0, a as f32) as u8
            };
            d[0] = convert(s[2]);
            d[1] = convert(s[1]);
            d[2] = convert(s[0]);
            d[3] = a;
        }
    }
}

fn build_argb_cursor(svg: &ParsedSvg, size_px: u32) -> HCURSOR {
    let decoded = svg
        .rasterize(size_px, size_px)
        .expect("cursor svg rasterize");
    let w = decoded.width as i32;
    let h = decoded.height as i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbm_color: HBITMAP =
        unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
            .expect("create cursor dib section");
    let byte_len = decoded.pixels.len();
    let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), byte_len) };
    linear_premul_rgba_to_srgb_premul_bgra(&decoded.pixels, dst);
    let mask_stride = (w as usize).div_ceil(16) * 2;
    let mask_bits = vec![0u8; mask_stride * h as usize];
    let hbm_mask: HBITMAP = unsafe { CreateBitmap(w, h, 1, 1, Some(mask_bits.as_ptr().cast())) };
    let hotspot = size_px / 2;
    let info = ICONINFO {
        fIcon: BOOL(0),
        xHotspot: hotspot,
        yHotspot: hotspot,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = unsafe { CreateIconIndirect(&info) }.expect("create indirect cursor icon");
    unsafe {
        let _ = DeleteObject(hbm_color.into());
        let _ = DeleteObject(hbm_mask.into());
    }
    HCURSOR(hicon.0)
}

fn destroy_custom(handle: HCURSOR) {
    if !handle.is_invalid() {
        unsafe {
            let _ = DestroyIcon(HICON(handle.0));
        }
    }
}

#[derive(Default)]
pub(crate) struct Win32CursorBank {
    standard: [HCURSOR; 13],
    custom_size_px: u32,
    grab: HCURSOR,
    grabbing: HCURSOR,
    row_resize: HCURSOR,
    retired: Vec<HCURSOR>,
}

impl Win32CursorBank {
    fn retire(&mut self, handle: HCURSOR) {
        if !handle.is_invalid() {
            self.retired.push(handle);
        }
    }

    pub(crate) fn drain_retired(&mut self) {
        for handle in self.retired.drain(..) {
            destroy_custom(handle);
        }
    }

    fn standard_handle(&mut self, cursor: Cursor) -> HCURSOR {
        let idx = cursor as usize;
        if self.standard[idx].is_invalid() {
            self.standard[idx] =
                unsafe { LoadCursorW(None, STANDARD_IDS[idx]) }.expect("load stock cursor");
        }
        self.standard[idx]
    }

    fn ensure_custom(&mut self, scale: ScaleFactor) -> (HCURSOR, HCURSOR, HCURSOR) {
        let target_px = cursor_pixel_size(scale);
        if self.custom_size_px != target_px
            || self.grab.is_invalid()
            || self.grabbing.is_invalid()
            || self.row_resize.is_invalid()
        {
            let next_grab = build_argb_cursor(parsed_grab_svg(), target_px);
            let next_grabbing = build_argb_cursor(parsed_grabbing_svg(), target_px);
            let next_row_resize = build_argb_cursor(parsed_row_resize_svg(), target_px);
            let prev_grab = std::mem::replace(&mut self.grab, next_grab);
            let prev_grabbing = std::mem::replace(&mut self.grabbing, next_grabbing);
            let prev_row_resize = std::mem::replace(&mut self.row_resize, next_row_resize);
            self.custom_size_px = target_px;
            self.retire(prev_grab);
            self.retire(prev_grabbing);
            self.retire(prev_row_resize);
        }
        (self.grab, self.grabbing, self.row_resize)
    }

    pub(crate) fn resolve(&mut self, cursor: Cursor, scale: ScaleFactor) -> HCURSOR {
        match cursor {
            Cursor::Grab => self.ensure_custom(scale).0,
            Cursor::Grabbing => self.ensure_custom(scale).1,
            Cursor::RowResize => self.ensure_custom(scale).2,
            other => self.standard_handle(other),
        }
    }

    #[cfg(test)]
    pub(crate) fn apply(&mut self, cursor: Cursor, scale: ScaleFactor) {
        let handle = self.resolve(cursor, scale);
        unsafe {
            SetCursor(Some(handle));
        }
        self.drain_retired();
    }

    #[cfg(test)]
    pub(crate) const fn cached_custom_size_px(&self) -> u32 {
        self.custom_size_px
    }

    #[cfg(test)]
    pub(crate) fn retired_count(&self) -> usize {
        self.retired.len()
    }
}

impl Drop for Win32CursorBank {
    fn drop(&mut self) {
        self.drain_retired();
        destroy_custom(std::mem::take(&mut self.grab));
        destroy_custom(std::mem::take(&mut self.grabbing));
        destroy_custom(std::mem::take(&mut self.row_resize));
    }
}
