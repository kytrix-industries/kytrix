use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

use url::Url;

use crate::{
    error::TransportError,
    proxy::{
        parse::parse_env_proxy,
        router::{ResolvedProxy, SystemProxyProvider},
    },
};

#[derive(Default)]
pub struct LinuxSystemProxy;

impl SystemProxyProvider for LinuxSystemProxy {
    fn resolve(&self, target: &Url) -> Result<ResolvedProxy, TransportError> {
        if let Some(env_proxy) = parse_env_proxy(target, &|k| std::env::var(k).ok())? {
            return Ok(env_proxy);
        }
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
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
            std::env::var(key).ok().hash(&mut hasher);
        }
        hasher.finish()
    }
}
