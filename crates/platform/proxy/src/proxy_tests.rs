use crate::{
    api::{SystemProxySource, build_winhttp_config},
    native::NativeProxySource,
};

#[test]
fn build_winhttp_config_maps_ok_and_fields() {
    assert!(build_winhttp_config(false, false, None, None, None).is_none());

    let built = build_winhttp_config(
        true,
        true,
        Some("http://pac".to_owned()),
        Some("127.0.0.1:8080".to_owned()),
        Some("localhost".to_owned()),
    )
    .unwrap();
    assert!(built.auto_detect);
    assert_eq!(built.auto_config_url.as_deref(), Some("http://pac"));
    assert_eq!(built.proxy.as_deref(), Some("127.0.0.1:8080"));
    assert_eq!(built.proxy_bypass.as_deref(), Some("localhost"));
}

#[cfg(windows)]
#[test]
fn windows_take_pwstr_handles_null_and_allocated_wide_string() {
    use windows::{
        Win32::System::Memory::{GMEM_FIXED, GlobalAlloc},
        core::PWSTR,
    };

    use crate::windows::take_pwstr;

    assert_eq!(take_pwstr(PWSTR::null()), None);

    let wide: Vec<u16> = "127.0.0.1:8080\0".encode_utf16().collect();
    let mem = unsafe { GlobalAlloc(GMEM_FIXED, wide.len() * 2) }.unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), mem.0.cast::<u16>(), wide.len());
    }
    let decoded = take_pwstr(PWSTR(mem.0.cast::<u16>()));
    assert_eq!(decoded.as_deref(), Some("127.0.0.1:8080"));
}

#[test]
fn native_source_exposes_expected_fingerprint_env_keys() {
    let source = NativeProxySource::default();
    let keys = source.fingerprint_env_keys();
    assert!(keys.contains(&"HTTP_PROXY"));
    assert!(keys.contains(&"HTTPS_PROXY"));
    assert!(keys.contains(&"ALL_PROXY"));
    assert!(keys.contains(&"NO_PROXY"));
    if cfg!(target_os = "macos") {
        assert_eq!(keys.len(), 4);
    } else {
        assert!(keys.contains(&"http_proxy"));
        assert!(keys.contains(&"https_proxy"));
        assert!(keys.contains(&"all_proxy"));
        assert!(keys.contains(&"no_proxy"));
        assert!(keys.contains(&"SOCKS_SERVER"));
    }
    let _ = source.query_winhttp_ie_config();
    assert_eq!(
        source.env_var("KYTRIX_NONEXISTENT_PROXY_TEST_ENV_KEY_0001"),
        None
    );
}
