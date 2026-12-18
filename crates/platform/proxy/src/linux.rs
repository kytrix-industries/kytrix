use crate::api::{SystemProxySource, WinHttpProxyConfig};

const LINUX_ENV_KEYS: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SOCKS_SERVER",
];

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxProxySource;

impl SystemProxySource for LinuxProxySource {
    fn query_winhttp_ie_config(&self) -> Option<WinHttpProxyConfig> {
        None
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn fingerprint_env_keys(&self) -> &'static [&'static str] {
        LINUX_ENV_KEYS
    }
}
