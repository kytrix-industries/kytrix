use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
};

use url::Url;

use super::os_windows_ffi::RealWinHttpBackend;
use crate::{
    error::TransportError,
    proxy::{
        parse::{parse_env_proxy, parse_winhttp_proxy_list, should_bypass},
        router::{ResolvedProxy, SystemProxyProvider},
    },
};

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct WinHttpProxyConfig {
    pub auto_detect: bool,
    pub auto_config_url: Option<String>,
    pub proxy: Option<String>,
    pub proxy_bypass: Option<String>,
}

pub(crate) trait WinHttpBackend: Send + Sync {
    fn query_ie_proxy_config(&self) -> Option<WinHttpProxyConfig>;
    fn get_env(&self, key: &str) -> Option<String>;
}

pub(crate) fn build_winhttp_config(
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

pub struct WindowsSystemProxy {
    backend: Arc<dyn WinHttpBackend>,
}

impl Default for WindowsSystemProxy {
    fn default() -> Self {
        Self {
            backend: Arc::new(RealWinHttpBackend),
        }
    }
}

impl WindowsSystemProxy {
    #[cfg(test)]
    pub(crate) fn with_backend(backend: impl WinHttpBackend + 'static) -> Self {
        Self {
            backend: Arc::new(backend),
        }
    }
}

impl SystemProxyProvider for WindowsSystemProxy {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError> {
        if let Some(cfg) = self.backend.query_ie_proxy_config()
            && let Some(proxy_list) = cfg.proxy.as_deref()
            && !proxy_list.trim().is_empty()
        {
            if let Some(bypass) = cfg.proxy_bypass.as_deref()
                && should_bypass(target, bypass)
            {
                return Ok(ResolvedProxy::Direct);
            }
            return parse_winhttp_proxy_list(proxy_list, target);
        }

        if let Some(env_proxy) = parse_env_proxy(target, &|k| self.backend.get_env(k))? {
            return Ok(env_proxy);
        }
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.backend.query_ie_proxy_config().hash(&mut hasher);
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "SOCKS_SERVER",
        ] {
            self.backend.get_env(key).hash(&mut hasher);
        }
        hasher.finish()
    }
}
