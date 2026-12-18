use crate::api::{SystemProxySource, WinHttpProxyConfig};

const MACOS_ENV_KEYS: &[&str] = &["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];

#[derive(Clone, Copy, Debug, Default)]
pub struct MacosProxySource;

impl SystemProxySource for MacosProxySource {
    fn query_winhttp_ie_config(&self) -> Option<WinHttpProxyConfig> {
        None
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn fingerprint_env_keys(&self) -> &'static [&'static str] {
        MACOS_ENV_KEYS
    }
}
