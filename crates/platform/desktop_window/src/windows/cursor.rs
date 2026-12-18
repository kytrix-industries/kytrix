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

use crate::types::{CursorBitmap, CursorKind, CursorRasterizer};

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

pub(crate) fn cursor_pixel_size(scale: f32) -> u32 {
    let dpi = (scale.max(1.0) * 96.0).round() as u32;
    let metric = unsafe { GetSystemMetricsForDpi(SM_CXCURSOR, dpi) };
    metric.clamp(24, 256) as u32
}

pub(crate) fn rgba_premul_to_bgra_premul(src: &[u8], dst: &mut [u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

pub(crate) fn build_argb_cursor(bitmap: &CursorBitmap) -> HCURSOR {
    let expected_len = bitmap.width as usize * bitmap.height as usize * 4;
    if bitmap.width == 0 || bitmap.height == 0 || bitmap.rgba_premul.len() != expected_len {
        return HCURSOR::default();
    }
    let w = bitmap.width as i32;
    let h = bitmap.height as i32;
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
    let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), expected_len) };
    rgba_premul_to_bgra_premul(&bitmap.rgba_premul, dst);
    let mask_stride = (w as usize).div_ceil(16) * 2;
    let mask_bits = vec![0u8; mask_stride * h as usize];
    let hbm_mask: HBITMAP = unsafe { CreateBitmap(w, h, 1, 1, Some(mask_bits.as_ptr().cast())) };
    let max_x = bitmap.width.saturating_sub(1) as f32;
    let max_y = bitmap.height.saturating_sub(1) as f32;
    let info = ICONINFO {
        fIcon: BOOL(0),
        xHotspot: bitmap.hotspot_x.round().clamp(0.0, max_x) as u32,
        yHotspot: bitmap.hotspot_y.round().clamp(0.0, max_y) as u32,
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
    rasterizer: Option<CursorRasterizer>,
    standard: [HCURSOR; 13],
    custom_size_px: u32,
    grab: HCURSOR,
    grabbing: HCURSOR,
    row_resize: HCURSOR,
    retired: Vec<HCURSOR>,
}

impl Win32CursorBank {
    pub(crate) fn new(rasterizer: Option<CursorRasterizer>) -> Self {
        let mut bank = Self::default();
        bank.rasterizer = rasterizer;
        bank
    }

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

    fn standard_handle(&mut self, cursor: CursorKind) -> HCURSOR {
        let idx = cursor as usize;
        if self.standard[idx].is_invalid() {
            self.standard[idx] =
                unsafe { LoadCursorW(None, STANDARD_IDS[idx]) }.expect("load stock cursor");
        }
        self.standard[idx]
    }

    fn rasterize_kind(&self, kind: CursorKind, size_px: u32) -> HCURSOR {
        self.rasterizer
            .as_ref()
            .and_then(|f| f(kind, size_px))
            .map_or_else(HCURSOR::default, |bmp| build_argb_cursor(&bmp))
    }

    fn ensure_custom(&mut self, scale: f32) -> (HCURSOR, HCURSOR, HCURSOR) {
        let target_px = cursor_pixel_size(scale);
        if self.custom_size_px != target_px
            || (self.rasterizer.is_some()
                && (self.grab.is_invalid()
                    || self.grabbing.is_invalid()
                    || self.row_resize.is_invalid()))
        {
            let next_grab = self.rasterize_kind(CursorKind::Grab, target_px);
            let next_grabbing = self.rasterize_kind(CursorKind::Grabbing, target_px);
            let next_row_resize = self.rasterize_kind(CursorKind::RowResize, target_px);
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

    pub(crate) fn resolve(&mut self, cursor: CursorKind, scale: f32) -> HCURSOR {
        let custom = match cursor {
            CursorKind::Grab => self.ensure_custom(scale).0,
            CursorKind::Grabbing => self.ensure_custom(scale).1,
            CursorKind::RowResize => self.ensure_custom(scale).2,
            other => return self.standard_handle(other),
        };
        if custom.is_invalid() {
            self.standard_handle(cursor)
        } else {
            custom
        }
    }

    #[cfg(test)]
    pub(crate) fn apply(&mut self, cursor: CursorKind, scale: f32) {
        let handle = self.resolve(cursor, scale);
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(handle));
        }
        self.drain_retired();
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
