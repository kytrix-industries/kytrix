use std::mem::size_of;

use windows::Win32::{
    Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
        QueryDisplayConfig,
    },
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HWND, LUID},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
    },
};

use crate::window::pacer::{self, TargetKey};

const QUERY_ATTEMPTS: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DisplaySource {
    pub adapter: LUID,
    pub source_id: u32,
    pub target_id: u32,
    pub refresh_hz: f64,
}

impl DisplaySource {
    pub(crate) fn target_key(self) -> TargetKey {
        TargetKey {
            adapter_low: self.adapter.LowPart,
            adapter_high: self.adapter.HighPart,
            source_id: self.source_id,
            target_id: self.target_id,
        }
    }

    pub(crate) fn valid_refresh_hz(self) -> Option<f32> {
        pacer::period_from_hz_f64(self.refresh_hz).map(|_| self.refresh_hz as f32)
    }
}

pub(crate) fn monitor_handle(hwnd: HWND) -> isize {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize
}

pub(crate) fn display_source(hwnd: HWND) -> Option<DisplaySource> {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    display_source_for_device(&info.szDevice)
}

fn display_source_for_device(device: &[u16; 32]) -> Option<DisplaySource> {
    for _ in 0..QUERY_ATTEMPTS {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != ERROR_SUCCESS || path_count == 0 {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if status != ERROR_SUCCESS {
            return None;
        }
        paths.truncate(path_count as usize);
        if let Some(source) = matching_source(device, &paths) {
            return Some(source);
        }
        return None;
    }
    None
}

fn matching_source(device: &[u16; 32], paths: &[DISPLAYCONFIG_PATH_INFO]) -> Option<DisplaySource> {
    let named = paths.iter().find_map(|path| {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        let status = unsafe {
            DisplayConfigGetDeviceInfo(
                &mut name as *mut DISPLAYCONFIG_SOURCE_DEVICE_NAME
                    as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER,
            )
        };
        if status != 0 || !device_name_matches(device, &name.viewGdiDeviceName) {
            return None;
        }
        let refresh_hz = rational_hz(
            f64::from(path.targetInfo.refreshRate.Numerator),
            f64::from(path.targetInfo.refreshRate.Denominator),
        )?;
        let source = DisplaySource {
            adapter: path.sourceInfo.adapterId,
            source_id: path.sourceInfo.id,
            target_id: path.targetInfo.id,
            refresh_hz,
        };
        Some((path.targetInfo.targetAvailable.as_bool(), source))
    })?;
    let (available, source) = named;
    if !available && paths.len() > 1 {
        return None;
    }
    Some(source)
}

fn rational_hz(numerator: f64, denominator: f64) -> Option<f64> {
    if numerator <= 0.0 || denominator <= 0.0 {
        return None;
    }
    let hz = numerator / denominator;
    hz.is_finite().then_some(hz)
}

fn device_name_matches(device: &[u16; 32], source: &[u16; 32]) -> bool {
    let length = |name: &[u16; 32]| {
        name.iter()
            .position(|unit| *unit == 0)
            .unwrap_or(name.len())
    };
    device[..length(device)] == source[..length(source)]
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::LUID;

    use super::{DisplaySource, device_name_matches, rational_hz};

    fn wide(text: &str) -> [u16; 32] {
        let mut name = [0u16; 32];
        for (slot, unit) in name.iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
        name
    }

    #[test]
    fn device_names_match_only_on_the_full_wide_string() {
        assert!(device_name_matches(
            &wide("\\\\.\\DISPLAY1"),
            &wide("\\\\.\\DISPLAY1")
        ));
        assert!(!device_name_matches(
            &wide("\\\\.\\DISPLAY1"),
            &wide("\\\\.\\DISPLAY2")
        ));
        assert!(!device_name_matches(
            &wide("\\\\.\\DISPLAY10"),
            &wide("\\\\.\\DISPLAY1")
        ));
        assert!(!device_name_matches(&wide(""), &wide("\\\\.\\DISPLAY1")));
    }

    #[test]
    fn refresh_rationals_need_positive_terms() {
        assert_eq!(rational_hz(60.0, 1.0), Some(60.0_f64));
        let ntsc = rational_hz(60000.0, 1001.0).expect("NTSC 有理刷新率");
        assert_eq!(
            ntsc,
            60_000.0 / 1001.0,
            "NTSC 60Hz 必须保留 60000/1001 的分数刷新率"
        );
        assert_eq!(rational_hz(0.0, 1.0), None);
        assert_eq!(rational_hz(60.0, 0.0), None);
        assert_eq!(rational_hz(-60.0, 1.0), None);
        assert_eq!(rational_hz(f64::NAN, 1.0), None);
    }

    #[test]
    fn display_sources_map_to_pacer_target_keys() {
        let source = DisplaySource {
            adapter: LUID {
                LowPart: 0xFFFF_0001,
                HighPart: 2,
            },
            source_id: 3,
            target_id: 4,
            refresh_hz: 144.0,
        };
        let key = source.target_key();
        assert_eq!(key.adapter_low, 0xFFFF_0001);
        assert_eq!(key.adapter_high, 2);
        assert_eq!(key.source_id, 3);
        assert_eq!(key.target_id, 4);
        assert_eq!(source.valid_refresh_hz(), Some(144.0));
    }
}
