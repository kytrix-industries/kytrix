use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
};

use platform_proxy::{api::SystemProxySource, native::NativeProxySource};
use url::Url;

use crate::{
    error::TransportError,
    proxy::{
        parse::{parse_env_proxy, parse_winhttp_proxy_list, should_bypass},
        router::{ResolvedProxy, SystemProxyProvider},
    },
};

pub struct OsSystemProxy {
    source: Arc<dyn SystemProxySource>,
}

impl Default for OsSystemProxy {
    fn default() -> Self {
        Self {
            source: Arc::new(NativeProxySource::default()),
        }
    }
}

impl OsSystemProxy {
    #[cfg(test)]
    pub(crate) fn with_source(source: impl SystemProxySource + 'static) -> Self {
        Self {
            source: Arc::new(source),
        }
    }
}

impl SystemProxyProvider for OsSystemProxy {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError> {
        if let Some(cfg) = self.source.query_winhttp_ie_config()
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

        if let Some(env_proxy) = parse_env_proxy(target, &|k| self.source.env_var(k))? {
            return Ok(env_proxy);
        }
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.source.query_winhttp_ie_config().hash(&mut hasher);
        for key in self.source.fingerprint_env_keys() {
            self.source.env_var(key).hash(&mut hasher);
        }
        hasher.finish()
    }
}
