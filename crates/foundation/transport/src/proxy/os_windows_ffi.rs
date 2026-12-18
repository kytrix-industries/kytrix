use std::{ffi::OsString, os::windows::ffi::OsStringExt};

use windows::{
    Win32::{
        Foundation::{GlobalFree, HGLOBAL},
        Networking::WinHttp::{
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
        },
    },
    core::PWSTR,
};

use super::os_windows::{WinHttpBackend, WinHttpProxyConfig, build_winhttp_config};

pub(crate) struct RealWinHttpBackend;

impl WinHttpBackend for RealWinHttpBackend {
    fn query_ie_proxy_config(&self) -> Option<WinHttpProxyConfig> {
        let mut raw = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
        let ok = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut raw) }.is_ok();
        let auto_config_url = take_pwstr(raw.lpszAutoConfigUrl);
        let proxy = take_pwstr(raw.lpszProxy);
        let proxy_bypass = take_pwstr(raw.lpszProxyBypass);
        build_winhttp_config(
            ok,
            raw.fAutoDetect.as_bool(),
            auto_config_url,
            proxy,
            proxy_bypass,
        )
    }

    fn get_env(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

pub(crate) fn take_pwstr(ptr: PWSTR) -> Option<String> {
    if ptr.0.is_null() {
        return None;
    }
    let slice = unsafe { ptr.as_wide() };
    let value = OsString::from_wide(slice).to_string_lossy().into_owned();
    let _ = unsafe { GlobalFree(Some(HGLOBAL(ptr.0.cast()))) };
    Some(value)
}
