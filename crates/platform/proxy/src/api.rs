#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct WinHttpProxyConfig {
    pub auto_detect: bool,
    pub auto_config_url: Option<String>,
    pub proxy: Option<String>,
    pub proxy_bypass: Option<String>,
}

pub trait SystemProxySource: Send + Sync {
    fn query_winhttp_ie_config(&self) -> Option<WinHttpProxyConfig>;
    fn env_var(&self, key: &str) -> Option<String>;
    fn fingerprint_env_keys(&self) -> &'static [&'static str];
}

pub fn build_winhttp_config(
    ok: bool,
    auto_detect: bool,
    auto_config_url: Option<String>,
    proxy: Option<String>,
    proxy_bypass: Option<String>,
) -> Option<WinHttpProxyConfig> {
    ok.then_some(WinHttpProxyConfig {
        auto_detect,
        auto_config_url,
        proxy,
        proxy_bypass,
    })
}
